#[cfg(windows)]
pub fn mark_file_sparse(f: &std::fs::File) -> bool {
    use std::os::windows::io::AsRawHandle;
    use windows::{
        Win32::Foundation::HANDLE, Win32::System::IO::DeviceIoControl,
        Win32::System::Ioctl::FSCTL_SET_SPARSE,
    };

    let handle = HANDLE(f.as_raw_handle());

    unsafe { DeviceIoControl(handle, FSCTL_SET_SPARSE, None, 0, None, 0, None, None).is_ok() }
}

/// Visit the allocated parts of a file in order. NTFS may round ranges to
/// cluster boundaries, so clip each answer to the requested byte interval.
#[cfg(windows)]
pub fn visit_allocated_ranges(
    file: &std::fs::File,
    window: std::ops::Range<u64>,
    mut visit: impl FnMut(std::ops::Range<u64>) -> bool,
) -> std::io::Result<()> {
    use std::{io, mem::{size_of, size_of_val}, os::windows::io::AsRawHandle};
    use windows::Win32::{
        Foundation::{ERROR_INVALID_FUNCTION, ERROR_INVALID_PARAMETER, ERROR_MORE_DATA, ERROR_NOT_SUPPORTED, HANDLE},
        System::{IO::DeviceIoControl, Ioctl::{FILE_ALLOCATED_RANGE_BUFFER, FSCTL_QUERY_ALLOCATED_RANGES}},
    };

    let end = window.end.min(i64::MAX as u64);
    let mut position = window.start;
    let mut ranges = [FILE_ALLOCATED_RANGE_BUFFER::default(); 64];
    while position < end {
        let query = FILE_ALLOCATED_RANGE_BUFFER { FileOffset: position as i64, Length: (end - position) as i64 };
        let mut bytes = 0;
        // All buffers are live until this synchronous call returns. ERROR_MORE_DATA
        // carries complete leading entries; continue from the last entry we consumed.
        let result = unsafe {
            DeviceIoControl(HANDLE(file.as_raw_handle()), FSCTL_QUERY_ALLOCATED_RANGES,
                Some((&raw const query).cast()), size_of_val(&query) as u32,
                Some(ranges.as_mut_ptr().cast()), size_of_val(&ranges) as u32, Some(&mut bytes), None)
        };
        let more = match result {
            Ok(()) => false,
            Err(e) if e.code() == ERROR_MORE_DATA.to_hresult() => true,
            Err(e) if [ERROR_INVALID_FUNCTION, ERROR_INVALID_PARAMETER, ERROR_NOT_SUPPORTED]
                .iter().any(|code| e.code() == code.to_hresult()) => return Err(io::ErrorKind::Unsupported.into()),
            Err(e) => return Err(e.into()),
        };
        let bytes = bytes as usize;
        if bytes > size_of_val(&ranges) || bytes % size_of::<FILE_ALLOCATED_RANGE_BUFFER>() != 0 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let before = position;
        for entry in &ranges[..bytes / size_of::<FILE_ALLOCATED_RANGE_BUFFER>()] {
            if entry.FileOffset < 0 || entry.Length <= 0 { return Err(io::ErrorKind::InvalidData.into()); }
            let start = (entry.FileOffset as u64).max(position);
            let stop = (entry.FileOffset as u64 + entry.Length as u64).min(end);
            if start < stop {
                if !visit(start..stop) { return Ok(()); }
                position = stop;
            }
        }
        if !more { break; }
        if position == before { return Err(io::ErrorKind::InvalidData.into()); }
    }
    Ok(())
}
