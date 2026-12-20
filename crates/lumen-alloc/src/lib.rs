//! The memory allocator of Lumen's executables.
//!
//! The script interpreter allocates and frees many small, short-lived blocks (strings,
//! argument lists, environments). The platform allocators handle that pattern slowly, the
//! Windows heap in particular, so every Lumen executable routes allocation through
//! [mimalloc](https://github.com/microsoft/mimalloc) by linking this crate. Libraries never
//! depend on it: the allocator is a choice of the final binary, and embedders keep theirs.
//!
//! An executable opts in with `use lumen_alloc as _;` in its `main.rs`.

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

#[cfg(test)]
mod tests {
    #[test]
    fn allocations_of_every_size_round_trip() {
        let mut blocks: Vec<Vec<u8>> = Vec::new();
        for shift in 0..20 {
            let len = (1usize << shift) + shift;
            let mut block = vec![0u8; len];
            block[0] = shift as u8;
            block[len - 1] = shift as u8;
            blocks.push(block);
        }
        for (shift, block) in blocks.iter().enumerate() {
            assert_eq!(block[0], shift as u8);
            assert_eq!(block[block.len() - 1], shift as u8);
        }
        let text: String = (0..10_000)
            .map(|i| char::from(b'a' + (i % 26) as u8))
            .collect();
        assert_eq!(text.len(), 10_000);
        let shared: std::sync::Arc<str> = text.into();
        let handles: Vec<_> = (0..4)
            .map(|_| {
                let shared = std::sync::Arc::clone(&shared);
                std::thread::spawn(move || shared.bytes().filter(|&b| b == b'a').count())
            })
            .collect();
        for handle in handles {
            assert_eq!(handle.join().unwrap_or(0), 385);
        }
    }
}
