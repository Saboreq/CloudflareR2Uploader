//! Part sizes for multipart uploads.

pub const MIB: u64 = 1024 * 1024;
pub const GIB: u64 = 1024 * MIB;
pub const MIN_PART_SIZE: u64 = 5 * MIB;
pub const MAX_PART_SIZE: u64 = 5 * GIB;
pub const MAX_PARTS: u64 = 10_000;
/// Slightly below the limit, so rounding never crosses it.
const PART_BUDGET: u64 = 9_990;

#[derive(Debug, PartialEq, Eq)]
pub struct FileTooLarge;

impl std::fmt::Display for FileTooLarge {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(
            "The file is too large for a single upload. It would need more than 10,000 parts of 5 GiB.",
        )
    }
}

impl std::error::Error for FileTooLarge {}

/// The configured part size in whole MiB, increased if the file would need too many parts.
pub fn part_size(file_size: u64, configured: u64) -> Result<u64, FileTooLarge> {
    let wanted = configured
        .clamp(MIN_PART_SIZE, MAX_PART_SIZE)
        .max(file_size.div_ceil(PART_BUDGET));
    let size = (wanted.div_ceil(MIB) * MIB).min(MAX_PART_SIZE);
    if part_count(file_size, size) > MAX_PARTS {
        return Err(FileTooLarge);
    }
    Ok(size)
}

/// An empty file still has one part.
pub fn part_count(file_size: u64, part_size: u64) -> u64 {
    file_size.div_ceil(part_size).max(1)
}

/// The offset and length of a part. Part numbers start at 1.
pub fn part_range(number: u32, part_size: u64, file_size: u64) -> (u64, u64) {
    let offset = u64::from(number - 1) * part_size;
    (offset, file_size.saturating_sub(offset).min(part_size))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_configured_size_is_used_for_normal_files() {
        assert_eq!(part_size(300 * MIB, 64 * MIB), Ok(64 * MIB));
        assert_eq!(part_count(300 * MIB, 64 * MIB), 5);
        assert_eq!(part_size(0, 1), Ok(MIN_PART_SIZE));
    }

    #[test]
    fn the_size_grows_to_stay_within_the_part_limit() {
        let size = part_size(1000 * GIB, MIN_PART_SIZE).unwrap();
        assert_eq!(size, 103 * MIB);
        assert!(part_count(1000 * GIB, size) <= PART_BUDGET);
        assert_eq!(part_size(60_000 * GIB, MIN_PART_SIZE), Err(FileTooLarge));
    }

    #[test]
    fn parts_cover_the_file_without_overlap() {
        let (file, part) = (129 * MIB + 17, 64 * MIB);
        assert_eq!(part_count(file, part), 3);
        assert_eq!(part_range(1, part, file), (0, part));
        assert_eq!(part_range(3, part, file), (128 * MIB, MIB + 17));
        assert_eq!(part_range(4, part, file).1, 0);
    }
}
