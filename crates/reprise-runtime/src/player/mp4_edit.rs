use std::io::{self, Read, Seek, SeekFrom};
use std::ops::Range;

pub(super) fn window(
    file: &mut (impl Read + Seek),
    track: usize,
    rate: u32,
) -> io::Result<Option<Range<u64>>> {
    let end = file.seek(SeekFrom::End(0))?;
    let Some(movie) = find(file, 0..end, b"moov", 0)? else {
        return Ok(None);
    };
    let Some(header) = find(file, movie.clone(), b"mvhd", 0)? else {
        return Ok(None);
    };
    let Some(track) = find(file, movie, b"trak", track)? else {
        return Ok(None);
    };
    let Some(edits) = find(file, track.clone(), b"edts", 0)? else {
        return Ok(None);
    };
    let Some(list) = find(file, edits, b"elst", 0)? else {
        return Ok(None);
    };
    let Some(media) = find(file, track, b"mdia", 0)? else {
        return Ok(None);
    };
    let Some(media_header) = find(file, media, b"mdhd", 0)? else {
        return Ok(None);
    };
    let movie_scale = timescale(file, header)?;
    let media_scale = timescale(file, media_header)?;
    if movie_scale == 0 || media_scale == 0 || list.end - list.start < 8 {
        return Ok(None);
    }
    file.seek(SeekFrom::Start(list.start))?;
    let version = read_u32(file)? >> 24;
    if read_u32(file)? != 1 {
        return Ok(None);
    }
    let (length, start) = match version {
        0 if list.end - list.start >= 20 => (
            u64::from(read_u32(file)?),
            i64::from(read_u32(file)? as i32),
        ),
        1 if list.end - list.start >= 28 => (read_u64(file)?, read_u64(file)? as i64),
        _ => return Ok(None),
    };
    if start < 0 || length == 0 || read_u32(file)? != 0x0001_0000 {
        return Ok(None);
    }
    let scale = |value: u64, denominator: u32| {
        let denominator = u128::from(denominator);
        u64::try_from((u128::from(value) * u128::from(rate) + denominator / 2) / denominator).ok()
    };
    Ok(scale(start as u64, media_scale)
        .zip(scale(length, movie_scale))
        .and_then(|(start, length)| start.checked_add(length).map(|end| start..end)))
}

fn find(
    file: &mut (impl Read + Seek),
    parent: Range<u64>,
    tag: &[u8; 4],
    mut skip: usize,
) -> io::Result<Option<Range<u64>>> {
    let mut offset = parent.start;
    while parent.end.saturating_sub(offset) >= 8 {
        file.seek(SeekFrom::Start(offset))?;
        let size = read_u32(file)?;
        let mut name = [0; 4];
        file.read_exact(&mut name)?;
        let (size, header) = match size {
            0 => (parent.end - offset, 8),
            1 if parent.end - offset >= 16 => (read_u64(file)?, 16),
            1 => break,
            size => (u64::from(size), 8),
        };
        if size < header || size > parent.end - offset {
            break;
        }
        if &name == tag {
            if skip == 0 {
                return Ok(Some(offset + header..offset + size));
            }
            skip -= 1;
        }
        offset += size;
    }
    Ok(None)
}

fn timescale(file: &mut (impl Read + Seek), bounds: Range<u64>) -> io::Result<u32> {
    if bounds.end - bounds.start < 4 {
        return Ok(0);
    }
    file.seek(SeekFrom::Start(bounds.start))?;
    let offset = match read_u32(file)? >> 24 {
        0 => 12,
        1 => 20,
        _ => return Ok(0),
    };
    if bounds.end - bounds.start < offset + 4 {
        return Ok(0);
    }
    file.seek(SeekFrom::Start(bounds.start + offset))?;
    read_u32(file)
}

fn read_u32(file: &mut impl Read) -> io::Result<u32> {
    let mut data = [0; 4];
    file.read_exact(&mut data)?;
    Ok(u32::from_be_bytes(data))
}

fn read_u64(file: &mut impl Read) -> io::Result<u64> {
    let mut data = [0; 8];
    file.read_exact(&mut data)?;
    Ok(u64::from_be_bytes(data))
}
