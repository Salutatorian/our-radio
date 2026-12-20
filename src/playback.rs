use std::collections::{hash_map::RandomState, HashMap};
use std::hash::BuildHasher;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum RadioSource {
    Vehicle([u64; 2]),
    World,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum VolumeSource {
    Vehicle([u64; 2]),
    Object([u64; 2]),
    Location(usize),
}

#[derive(Default)]
pub struct VolumeMemory {
    active: Option<VolumeSource>,
    levels: HashMap<VolumeSource, u8>,
}

impl VolumeMemory {
    pub fn select(&mut self, source: VolumeSource, default: u8) -> Option<u8> {
        if self.active == Some(source) {
            return None;
        }
        self.active = Some(source);
        Some(self.levels.get(&source).copied().unwrap_or(default))
    }

    pub fn save(&mut self, volume: u8) {
        if let Some(source) = self.active {
            self.levels.insert(source, volume);
        }
    }
}

pub fn location_id(locations: &mut Vec<[f32; 3]>, point: [f32; 3]) -> usize {
    let nearest = locations
        .iter()
        .enumerate()
        .filter_map(|(id, location)| {
            let distance: f32 = location
                .into_iter()
                .zip(point)
                .map(|(a, b)| (a - b).powi(2))
                .sum();
            (distance <= 1.0).then_some((id, distance))
        })
        .min_by(|a, b| a.1.total_cmp(&b.1));
    if let Some((id, _)) = nearest {
        id
    } else {
        let id = locations.len();
        locations.push(point);
        id
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Checkpoint {
    pub track: usize,
    pub packet: u64,
}

#[derive(Default)]
pub struct PlaybackMemory {
    active: Option<RadioSource>,
    saved: HashMap<RadioSource, Checkpoint>,
    seed: RandomState,
}

impl PlaybackMemory {
    pub fn is_active(&self, source: RadioSource) -> bool {
        self.active == Some(source)
    }

    pub fn switch(
        &mut self,
        next: RadioSource,
        current: Checkpoint,
        last_audible: Option<usize>,
        track_count: usize,
    ) -> Option<Checkpoint> {
        if self.is_active(next) {
            return None;
        }
        if let Some(previous) = self.active.replace(next) {
            self.saved.insert(previous, current);
        }
        if let Some(saved) = self.saved.remove(&next) {
            return Some(saved);
        }
        if next == RadioSource::World || track_count < 2 {
            return Some(Checkpoint::default());
        }
        let seed = self.seed.hash_one(next) as usize;
        let track = if let Some(last) = last_audible.filter(|&last| last < track_count) {
            let draw = seed % (track_count - 1);
            draw + usize::from(draw >= last)
        } else {
            seed % track_count
        };
        Some(Checkpoint { track, packet: 0 })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn volume_is_independent_for_each_car_object_and_location() {
        let mut memory = VolumeMemory::default();
        let sources = [
            VolumeSource::Vehicle([1, 2]),
            VolumeSource::Vehicle([3, 4]),
            VolumeSource::Object([1, 2]),
            VolumeSource::Object([3, 4]),
            VolumeSource::Location(0),
            VolumeSource::Location(1),
        ];
        let levels = [0, 100, 60, 25, 45, 50];
        for (source, level) in sources.into_iter().zip(levels) {
            assert_eq!(memory.select(source, 35), Some(35));
            memory.save(level);
            assert_eq!(memory.select(source, 35), None);
        }
        for (source, level) in sources.into_iter().zip(levels) {
            assert_eq!(memory.select(source, 35), Some(level));
        }
        assert_eq!(VolumeMemory::default().select(sources[0], 35), Some(35));
    }

    #[test]
    fn location_fallback_matches_nearby_reentry_but_not_distant_radios() {
        let mut locations = Vec::new();
        assert_eq!(location_id(&mut locations, [0.0, 0.0, 0.0]), 0);
        assert_eq!(location_id(&mut locations, [0.6, 0.0, 0.5]), 0);
        assert_eq!(location_id(&mut locations, [1.5, 0.0, 0.0]), 1);
        assert_eq!(location_id(&mut locations, [0.9, 0.0, 0.0]), 1);
        assert_eq!(locations.len(), 2);
    }

    #[test]
    fn new_car_starts_on_a_different_song_and_returning_preserves_the_checkpoint() {
        let mut memory = PlaybackMemory::default();
        let a = RadioSource::Vehicle([10, 1]);
        let b = RadioSource::Vehicle([10, 2]);
        let first = memory.switch(a, Checkpoint::default(), None, 2).unwrap();
        let saved_a = Checkpoint {
            packet: 128,
            ..first
        };
        assert_eq!(memory.switch(a, saved_a, Some(first.track), 2), None);
        let second = memory.switch(b, saved_a, Some(first.track), 2).unwrap();
        assert_ne!(second.track, first.track);
        assert_eq!(second.packet, 0);
        assert_eq!(
            memory.switch(a, second, Some(second.track), 2),
            Some(saved_a)
        );
    }

    #[test]
    fn the_world_queue_and_single_song_vehicle_keep_independent_positions() {
        let mut memory = PlaybackMemory::default();
        let car = RadioSource::Vehicle([10, 1]);
        assert_eq!(
            memory.switch(RadioSource::World, Checkpoint::default(), None, 1),
            Some(Checkpoint::default())
        );
        let world = Checkpoint {
            track: 0,
            packet: 512,
        };
        assert_eq!(
            memory.switch(car, world, Some(0), 1),
            Some(Checkpoint::default())
        );
        assert_eq!(
            memory.switch(RadioSource::World, Checkpoint::default(), Some(0), 1),
            Some(world)
        );
    }

    #[test]
    fn an_empty_playlist_has_no_random_draw() {
        let mut memory = PlaybackMemory::default();
        let car = RadioSource::Vehicle([10, 1]);
        assert_eq!(
            memory.switch(car, Checkpoint::default(), None, 0),
            Some(Checkpoint::default())
        );
        assert_eq!(memory.switch(car, Checkpoint::default(), None, 0), None);
    }
}
