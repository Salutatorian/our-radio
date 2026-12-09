use rodio::Source;
use std::{fs::File, path::Path, time::Duration};
use symphonia::core::{
    audio::SampleBuffer,
    codecs::{Decoder, DecoderOptions, CODEC_TYPE_NULL},
    errors::Error,
    formats::{FormatOptions, FormatReader},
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
    pub fn open(path: &Path) -> Result<Self, String> {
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
        let mut song = Song { format, decoder, track, buffer: None, pos: 0, channels: 2, rate: 44_100, title, artist };
        if !song.refill() {
            return Err("no audio in file".into());
        }
        Ok(song)
    }

    fn refill(&mut self) -> bool {
        let mut errors = 0;
        loop {
            let Ok(packet) = self.format.next_packet() else {
                return false;
            };
            if packet.track_id() != self.track {
                continue;
            }
            match self.decoder.decode(&packet) {
                Ok(decoded) => {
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
            if !self.refill() {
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
