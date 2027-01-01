use std::io::{self, ErrorKind, IoSlice};

/// Finish a whole chunk before the caller marks it received. A device can
/// acknowledge a prefix and report a media error on the next syscall.
pub(crate) fn write_all_at(
    mut offset: u64,
    mut pending: &mut [IoSlice<'_>],
    mut write: impl FnMut(u64, &[IoSlice<'_>]) -> io::Result<usize>,
) -> io::Result<usize> {
    let mut remaining: usize = pending.iter().map(|buf| buf.len()).sum();
    let total = remaining;
    IoSlice::advance_slices(&mut pending, 0);
    while remaining != 0 {
        let written = match write(offset, pending) {
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            result => result?,
        };
        if written == 0 { return Err(ErrorKind::WriteZero.into()); }
        remaining = remaining.checked_sub(written).ok_or(ErrorKind::InvalidData)?;
        if remaining != 0 {
            offset = offset.checked_add(written as u64).ok_or(ErrorKind::InvalidInput)?;
            IoSlice::advance_slices(&mut pending, written);
        }
    }
    Ok(total)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_writes_cross_buffer_boundaries_and_interrupts_retry_the_same_offset() {
        let mut bufs = [IoSlice::new(b""), IoSlice::new(b"ab"), IoSlice::new(b"cdef")];
        let mut attempts = Vec::new();
        let mut data = Vec::new();
        let count = write_all_at(7, &mut bufs, |offset, pending| {
            attempts.push(offset);
            if attempts.len() == 2 { return Err(ErrorKind::Interrupted.into()); }
            let next: Vec<u8> = pending.iter().flat_map(|buf| buf.iter().copied()).take(3).collect();
            data.extend_from_slice(&next);
            Ok(next.len())
        }).unwrap();
        assert_eq!(count, 6);
        assert_eq!(attempts, [7, 10, 10]);
        assert_eq!(data, b"abcdef");
    }

    #[test]
    fn zero_progress_stops_and_an_error_after_a_prefix_preserves_its_os_code() {
        let mut bufs = [IoSlice::new(b"123")];
        let error = write_all_at(0, &mut bufs, |_, _| Ok(0)).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::WriteZero);
        let error = write_all_at(0, &mut bufs, |at, _| {
            if at == 0 { Ok(1) } else { Err(io::Error::from_raw_os_error(1167)) }
        }).unwrap_err();
        assert_eq!(error.raw_os_error(), Some(1167));
    }

    #[test]
    fn empty_writes_do_not_touch_the_device_and_offsets_never_wrap() {
        assert_eq!(write_all_at(0, &mut [IoSlice::new(b"")], |_, _| panic!()).unwrap(), 0);
        assert_eq!(write_all_at(u64::MAX, &mut [IoSlice::new(b"ab")], |_, _| Ok(1))
            .unwrap_err().kind(), ErrorKind::InvalidInput);
    }
}
