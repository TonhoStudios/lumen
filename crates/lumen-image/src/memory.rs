//! The memory that images being decoded hold together, across the threads of the process.
//!
//! A decode needs several times the memory its pixels take: the unpacked data, sample planes or
//! coefficients exist next to the RGBA pixels. A page loads its images on several threads and
//! paints on another, so photos decoded at the same time would add up their peaks. Each decoder
//! therefore reserves its peak, known once it has read the image's header, before it allocates.

use lumen_limits::{MemoryGate, MemoryReservation};

/// Bytes that the images being decoded may hold at once, intermediate buffers included: several
/// photos of a few megapixels, or dozens of icons and thumbnails. A larger image decodes alone.
///
/// Measured on pages of large photos loaded in parallel: half of this makes JPEG photos load
/// about 1.5 times slower, and more of it shortens the load less than it raises the peak.
pub const MAX_CONCURRENT_DECODE_BYTES: usize = 64 * 1024 * 1024;

static DECODES: MemoryGate = MemoryGate::new(MAX_CONCURRENT_DECODE_BYTES);

/// The memory one decode holds. Given back when dropped.
#[derive(Debug, Default)]
pub(crate) struct DecodeMemory {
    reservation: Option<MemoryReservation<'static>>,
}

impl DecodeMemory {
    /// Waits until this decode may hold `peak` bytes. Decoders call it once, after checking the
    /// image's size and before allocating its buffers.
    pub(crate) fn reserve(&mut self, peak: usize) {
        // Asking again while holding memory could wait for a thread that waits for this one.
        debug_assert!(self.reservation.is_none(), "memory is reserved once");
        if self.reservation.is_none() {
            self.reservation = Some(DECODES.reserve(peak));
        }
    }

    /// Ends the decode: what is left reserved for its result, of `bytes`.
    pub(crate) fn finish(self, bytes: usize) -> Option<MemoryReservation<'static>> {
        let mut reservation = self.reservation?;
        reservation.shrink_to(bytes);
        Some(reservation)
    }
}
