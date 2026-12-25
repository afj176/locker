//! Private, bounded read cache for one single-writer FUSE lease.
//! Only complete, committed pages are cached. All writes remain synchronous.
use locker_core::storage::PAGE;

struct Page {
    ino: u64,
    number: usize,
    data: Box<[u8]>,
}

// Direct mapping bounds both allocation and eviction work. A new lease
// always starts empty, even on a node which used to own the same file.
pub(super) struct Pages(Vec<Option<Page>>);
impl Default for Pages {
    fn default() -> Self {
        Self((0..2 * 1024 * 1024 / PAGE).map(|_| None).collect())
    }
}
impl Pages {
    pub fn forget(&mut self, ino: u64) {
        for slot in &mut self.0 {
            if slot.as_ref().is_some_and(|p| p.ino == ino) {
                *slot = None;
            }
        }
    }
    pub fn update(&mut self, ino: u64, mut start: usize, mut bytes: &[u8]) {
        while !bytes.is_empty() {
            let number = start / PAGE;
            let n = bytes.len().min(PAGE - start % PAGE);
            let i = number % self.0.len();
            if n == PAGE {
                self.0[i] = Some(Page {
                    ino,
                    number,
                    data: bytes[..n].into(),
                });
            } else if let Some(p) = &mut self.0[i]
                && p.ino == ino
                && p.number == number
            {
                let offset = start % PAGE;
                p.data[offset..offset + n].copy_from_slice(&bytes[..n]);
            }
            bytes = &bytes[n..];
            start += n;
        }
    }
    pub fn get(&self, ino: u64, mut start: usize, len: usize) -> Option<Vec<u8>> {
        let mut data = Vec::with_capacity(len);
        while data.len() < len {
            let number = start / PAGE;
            let page = self.0[number % self.0.len()].as_ref()?;
            if page.ino != ino || page.number != number {
                return None;
            }
            let offset = start % PAGE;
            let n = (PAGE - offset).min(len - data.len());
            data.extend_from_slice(&page.data[offset..offset + n]);
            start += n;
        }
        Some(data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn partial_writes_eviction_and_truncation() {
        let mut pages = Pages::default();
        pages.update(1, 0, &vec![7; 2 * PAGE]);
        pages.update(1, PAGE - 1, &[2, 3]);
        assert_eq!(pages.get(1, PAGE - 2, 4).unwrap(), [7, 2, 3, 7]);
        assert!(pages.get(2, 0, 1).is_none());
        pages.update(1, pages.0.len() * PAGE, &[8; PAGE]);
        assert!(pages.get(1, 0, 1).is_none());
        pages.forget(1);
        pages.update(1, PAGE, &[5, 6]);
        assert!(pages.get(1, PAGE, 4).is_none());
    }
}
