use rodio::Source;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::{fs::File, path::Path, time::Duration};
use symphonia::core::{
    audio::SampleBuffer,
    codecs::{Decoder, DecoderOptions, CODEC_TYPE_NULL},
    errors::Error,
    formats::{FormatOptions, FormatReader, SeekMode, SeekTo},
    io::MediaSourceStream,
    meta::{MetadataOptions, MetadataRevision, StandardTagKey},
    probe::Hint,
};

// rodio 0.19 hides the file length from symphonia, so its MP4 reader fails to
// seek and rodio panics on every .m4a. Opening the File directly avoids that.
pub struct Song {
    format: Box<dyn FormatReader>,
    decoder: Box<dyn Decoder>,
    track: u32,
    buffer: Option<SampleBuffer<f32>>,
    pos: usize,
    channels: u16,
    rate: u32,
    packet_at: Arc<AtomicU64>,
    pub title: Option<String>,
    pub artist: Option<String>,
}

fn read_tags(revision: Option<&MetadataRevision>, title: &mut Option<String>, artist: &mut Option<String>) {
    let Some(revision) = revision else {
        return;
    };
    for tag in revision.tags() {
        let slot = match tag.std_key {
            Some(StandardTagKey::TrackTitle) => &mut *title,
            Some(StandardTagKey::Artist) => &mut *artist,
            _ => continue,
        };
        let text = tag.value.to_string().trim().to_string();
        if slot.is_none() && !text.is_empty() {
            *slot = Some(text);
        }
    }
}

impl Song {
    pub fn open(path: &Path, resume_at: u64) -> Result<Self, String> {
        if resume_at != 0 {
            if let Ok(song) = Self::open_at(path, resume_at) {
                return Ok(song);
            }
        }
        Self::open_at(path, 0)
    }

    fn open_at(path: &Path, resume_at: u64) -> Result<Self, String> {
        let file = File::open(path).map_err(|e| e.to_string())?;
        let stream = MediaSourceStream::new(Box::new(file), Default::default());
        let mut hint = Hint::new();
        if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
            hint.with_extension(ext);
        }
        let options = FormatOptions { enable_gapless: true, ..Default::default() };
        let mut probed = symphonia::default::get_probe()
            .format(&hint, stream, &options, &MetadataOptions::default())
            .map_err(|e| e.to_string())?;
        let (mut title, mut artist) = (None, None);
        if let Some(mut metadata) = probed.metadata.get() {
            read_tags(metadata.skip_to_latest(), &mut title, &mut artist);
        }
        let mut format = probed.format;
        read_tags(format.metadata().skip_to_latest(), &mut title, &mut artist);
        let track = format
            .tracks()
            .iter()
            .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)
            .ok_or("no audio track")?;
        let decoder = symphonia::default::get_codecs()
            .make(&track.codec_params, &DecoderOptions::default())
            .map_err(|e| e.to_string())?;
        let track = track.id;
        let mut song = Song {
            format, decoder, track, buffer: None, pos: 0, channels: 2, rate: 44_100,
            packet_at: Arc::new(AtomicU64::new(0)), title, artist,
        };
        if resume_at != 0 {
            let seeked = song.format.seek(SeekMode::Accurate, SeekTo::TimeStamp {
                ts: resume_at, track_id: track,
            }).map_err(|error| error.to_string())?;
            if seeked.actual_ts > resume_at {
                return Err("seek passed saved track position".into());
            }
            song.decoder.reset();
        }
        if !song.refill(resume_at) {
            return Err("no audio in file".into());
        }
        Ok(song)
    }

    pub fn packet_position(&self) -> Arc<AtomicU64> {
        Arc::clone(&self.packet_at)
    }

    fn refill(&mut self, resume_at: u64) -> bool {
        let mut errors = 0;
        let mut preroll = 0;
        loop {
            let Ok(packet) = self.format.next_packet() else {
                return false;
            };
            if packet.track_id() != self.track {
                continue;
            }
            match self.decoder.decode(&packet) {
                Ok(decoded) => {
                    if packet.ts() < resume_at {
                        preroll += 1;
                        if preroll >= 32 {
                            return false;
                        }
                        continue;
                    }
                    if decoded.frames() == 0 {
                        continue;
                    }
                    let spec = *decoded.spec();
                    let mut buffer = SampleBuffer::<f32>::new(decoded.capacity() as u64, spec);
                    buffer.copy_interleaved_ref(decoded);
                    self.channels = spec.channels.count() as u16;
                    self.rate = spec.rate;
                    self.buffer = Some(buffer);
                    self.pos = 0;
                    // Track decoded audio rather than the sink clock, which
                    // also advances while the pause effect outputs silence.
                    self.packet_at.store(packet.ts(), Ordering::Relaxed);
                    return true;
                }
                Err(Error::DecodeError(_)) if errors < 3 => errors += 1,
                Err(_) => return false,
            }
        }
    }

    fn remaining(&self) -> usize {
        self.buffer.as_ref().map_or(0, |b| b.samples().len() - self.pos)
    }
}

impl Iterator for Song {
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        while self.remaining() == 0 {
            if !self.refill(0) {
                return None;
            }
        }
        let sample = self.buffer.as_ref()?.samples()[self.pos];
        self.pos += 1;
        Some(sample)
    }
}

impl Source for Song {
    fn current_frame_len(&self) -> Option<usize> {
        Some(self.remaining())
    }

    fn channels(&self) -> u16 {
        self.channels
    }

    fn sample_rate(&self) -> u32 {
        self.rate
    }

    fn total_duration(&self) -> Option<Duration> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check_resume(path: &Path) {
        let mut original = Song::open(path, 0).unwrap();
        let samples = original.sample_rate() as usize * original.channels() as usize;
        assert_eq!(original.by_ref().take(samples).count(), samples);
        let checkpoint = original.packet_position().load(Ordering::Relaxed);
        assert_ne!(checkpoint, 0);

        let mut resumed = Song::open(path, checkpoint).unwrap();
        assert_eq!(resumed.packet_position().load(Ordering::Relaxed), checkpoint, "{path:?}");
        assert_eq!(resumed.by_ref().take(samples).count(), samples);
    }

    #[test]
    fn wav_resumes_at_saved_packet_and_out_of_range_seek_restarts() {
        let path = std::env::temp_dir().join(format!("our-radio-resume-{}.wav", std::process::id()));
        let data_len = 8_000u32 * 2 * 3;
        let mut wav = Vec::new();
        wav.extend(b"RIFF");
        wav.extend((36 + data_len).to_le_bytes());
        wav.extend(b"WAVEfmt ");
        wav.extend(16u32.to_le_bytes()); // PCM format chunk size
        wav.extend(1u16.to_le_bytes()); // PCM encoding
        wav.extend(1u16.to_le_bytes()); // mono
        wav.extend(8_000u32.to_le_bytes());
        wav.extend(16_000u32.to_le_bytes());
        wav.extend(2u16.to_le_bytes()); // block align
        wav.extend(16u16.to_le_bytes());
        wav.extend(b"data");
        wav.extend(data_len.to_le_bytes());
        wav.resize(wav.len() + data_len as usize, 0);
        std::fs::write(&path, wav).unwrap();
        check_resume(&path);
        let fallback = Song::open(&path, 1_000_000_000).unwrap();
        assert_eq!(fallback.packet_position().load(Ordering::Relaxed), 0);
        drop(fallback);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    #[ignore = "requires test audio named resume.{mp3,m4a,flac,ogg,wav} in OUR_RADIO_TEST_AUDIO"]
    fn seek_fixture_formats() {
        let dir = std::path::PathBuf::from(std::env::var_os("OUR_RADIO_TEST_AUDIO").unwrap());
        for ext in ["mp3", "m4a", "flac", "ogg", "wav"] {
            check_resume(&dir.join("resume").with_extension(ext));
        }
    }
}
