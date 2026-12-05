//! Natural filename order and four-digit camera counter rollover.

use std::cmp::Ordering;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

/// Put an imported stack in deterministic capture order.
///
/// Digit runs compare numerically. A single filename series that crosses the end of a
/// four-digit camera counter starts with its high-numbered frames.
pub fn order_source_paths(paths: &mut [PathBuf]) {
    order_sources(paths, PathBuf::as_path);
}

/// Apply capture order while keeping an imported path paired with its owned entry.
pub fn order_sources<T>(entries: &mut [T], path: impl Fn(&T) -> &Path) {
    entries.sort_by(|left, right| {
        natural_cmp(
            path(left).as_os_str().as_encoded_bytes(),
            path(right).as_os_str().as_encoded_bytes(),
        )
    });
    if let Some(split) = rollover(entries.iter().map(path)) {
        entries.rotate_left(split);
    }
}

/// Compare ASCII digit runs without parsing a potentially unbounded integer.
fn natural_cmp(left: &[u8], right: &[u8]) -> Ordering {
    let fallback = left.cmp(right);
    let (mut left, mut right) = (left, right);
    while let (Some((&a, a_tail)), Some((&b, b_tail))) = (left.split_first(), right.split_first()) {
        if a.is_ascii_digit() && b.is_ascii_digit() {
            let (digits_a, rest_a) = take_number(left);
            let (digits_b, rest_b) = take_number(right);
            let order = digits_a
                .len()
                .cmp(&digits_b.len())
                .then_with(|| digits_a.cmp(digits_b));
            if order != Ordering::Equal {
                return order;
            }
            (left, right) = (rest_a, rest_b);
        } else {
            if a != b {
                return a.cmp(&b);
            }
            (left, right) = (a_tail, b_tail);
        }
    }
    left.len().cmp(&right.len()).then(fallback)
}

/// Split off and normalize the leading digit run.
fn take_number(bytes: &[u8]) -> (&[u8], &[u8]) {
    let count = bytes
        .iter()
        .take_while(|byte| byte.is_ascii_digit())
        .count();
    let (digits, rest) = bytes.split_at(count);
    let first = digits
        .iter()
        .position(|&digit| digit != b'0')
        .unwrap_or(count);
    (digits.get(first..).unwrap_or_default(), rest)
}

/// A camera counter within one directory and filename pattern.
struct Counter<'a> {
    /// Canonical parent of the image.
    directory: Option<&'a Path>,
    /// Filename stem before the four digits, including any date prefix.
    prefix: &'a str,
    /// Shared derivative suffix, such as `-2`.
    edit: &'a str,
    /// Format suffix.
    extension: Option<&'a OsStr>,
    /// Frame counter within the camera's current series.
    number: u16,
}

/// Read the final four digits, optionally before a shared numbered edit suffix.
fn read_counter(path: &Path) -> Option<Counter<'_>> {
    let stem = path.file_stem()?.to_str()?;
    let (stem, edit) = stem
        .rsplit_once('-')
        .filter(|&(base, suffix)| {
            base.bytes()
                .rev()
                .take(4)
                .filter(u8::is_ascii_digit)
                .count()
                == 4
                && !suffix.is_empty()
                && suffix.bytes().all(|byte| byte.is_ascii_digit())
        })
        .map_or((stem, ""), |(base, suffix)| (base, suffix));
    let (prefix, digits) = stem.split_at_checked(stem.len().checked_sub(4)?)?;
    if prefix.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    Some(Counter {
        directory: path.parent(),
        prefix,
        edit,
        extension: path.extension(),
        number: digits.parse().ok()?,
    })
}

/// A near-end to near-start wrap leaves a gap larger than half the counter.
///
/// Require one coherent series so mixed directories or naming schemes keep
/// their normal order. Missing frames within either half are allowed.
fn rollover<'a>(paths: impl Iterator<Item = &'a Path>) -> Option<usize> {
    let mut frames = paths.map(read_counter);
    let first = frames.next()??;
    if first.number >= 1_000 {
        return None;
    }
    let mut previous = first.number;
    let mut split = None;
    for (index, next) in frames.enumerate() {
        let next = next?;
        if (next.directory, next.prefix, next.edit, next.extension)
            != (first.directory, first.prefix, first.edit, first.extension)
            || next.number <= previous
        {
            return None;
        }
        if next.number.saturating_sub(previous) > 5_000 {
            split = Some(index.saturating_add(1));
        }
        previous = next.number;
    }
    if previous < 9_000 {
        return None;
    }
    split
}
