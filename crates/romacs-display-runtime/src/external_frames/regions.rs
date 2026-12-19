//! The shared memory regions one stream's peer mapped, by the peer's id,
//! read through `romacs_record::RegionReader`: sealed against resizing,
//! mapped read-only, copied out before use.

use std::collections::HashMap;
use std::os::fd::{AsFd, OwnedFd};

use romacs_record::RegionReader;
use romacs_record::surface::RegionMap;

/// The most regions one stream keeps mapped.
pub(super) const MAX_REGIONS: usize = 16;

#[derive(Default)]
pub(super) struct Regions(HashMap<u64, RegionReader>);

impl Regions {
    /// Map MAP's region from FD, replacing one of its id; FD closes.
    ///
    /// # Errors
    /// The stream holds [`MAX_REGIONS`] others, or the descriptor is
    /// unsealed, shorter than the region's size or will not map.
    pub fn map(&mut self, map: RegionMap, fd: &OwnedFd) -> Result<(), String> {
        if !self.0.contains_key(&map.region) && self.0.len() >= MAX_REGIONS {
            return Err(format!("a stream maps at most {MAX_REGIONS} regions"));
        }
        let len = usize::try_from(map.size).map_err(|error| error.to_string())?;
        let reader = RegionReader::open_len(fd.as_fd(), len).map_err(|error| format!("region {}: {error}", map.region))?;
        self.0.insert(map.region, reader);
        Ok(())
    }

    /// Forget REGION; whether it was mapped.
    pub fn unmap(&mut self, region: u64) -> bool { self.0.remove(&region).is_some() }

    /// REGION, when mapped.
    pub fn get(&self, region: u64) -> Option<&RegionReader> { self.0.get(&region) }
}
