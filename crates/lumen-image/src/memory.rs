//! The memory that images being decoded hold together, across the threads of the process.
//!
//! A decode needs several times the memory its pixels take: the unpacked data, sample planes or
//! coefficients exist next to the RGBA pixels. A page loads its images on several threads and
//! paints on another, so photos decoded at the same time would add up their peaks. Each decoder
//! therefore reserves its peak, known once it has read the image's header, before it allocates.

use lumen_limits::{MemoryGate, MemoryReservation};

/// Bytes that the images being decoded may hold at once, intermediate buffers included. A
/// larger image decodes alone.
///
/// This guards against pages made to exhaust memory and must not slow ordinary ones: it has
/// room for a photo of several megapixels on every loader thread. Measured on pages of 20 to 24
/// photos of 2 and 3 megapixels, it loads them as fast as no limit does, while a quarter of it
/// made JPEG photos about 1.4 times slower.
pub const MAX_CONCURRENT_DECODE_BYTES: usize = 256 * 1024 * 1024;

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
