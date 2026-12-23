//! The zip writer: stored (no compression, like upstream's default), streamed, zip64 as needed.
//!
//! Written by hand (not with the `zip` crate's writer) for the two flavours upstream offers
//! that the crate cannot produce (upstream `szip.py`):
//! - **cp437 names** (`?zip=dos`): the name bytes in the old DOS code page, without the UTF-8
//!   flag, for unzippers that ignore the flag (old Windows Explorer, some embedded tools). A
//!   character cp437 lacks becomes `_` (upstream: `encode("cp437", "replace")`, then `?` → `_`).
//! - **CRC first** (`?zip=crc`): each file is read twice, once for its CRC-32, so the local
//!   header carries the real CRC and sizes and there is no data descriptor (bit 3), for readers
//!   that cannot handle streamed zips. Slower: every byte is read from disk twice.
//!
//! The size of every entry is known up front (taken when the file is opened; a file that grows
//! or shrinks meanwhile is cut or zero-padded to it, see `ExactLen`), so only the CRC is ever
//! deferred. Zip64: an entry of 4 GiB or more gets the zip64 extra field (local and central)
//! and 8-byte descriptor sizes; offsets past 4 GiB or more than 65535 entries get zip64 extras
//! in the central directory and the zip64 end records.

use std::io::{self, Read, Seek, SeekFrom, Write};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::{ExactLen, Stats, ZipNames, ZipOpts, open};
use fp_vfs::WalkItem;

const MAX32: u64 = 0xFFFF_FFFF;

/// The DOS code page 437, bytes 0x80–0xFF (0x00–0x7F are ASCII).
const CP437_HIGH: &str = "ÇüéâäàåçêëèïîìÄÅÉæÆôöòûùÿÖÜ¢£¥₧ƒáíóúñÑªº¿⌐¬½¼¡«»░▒▓│┤╡╢╖╕╣║╗╝╜╛┐\
└┴┬├─┼╞╟╚╔╩╦╠═╬╧╨╤╥╙╘╒╓╫╪┘┌█▄▌▐▀αßΓπΣσµτΦΘΩδ∞φε∩≡±≥≤⌠⌡÷≈°∙·√ⁿ²■\u{a0}";

/// `name` in cp437; what it lacks, and `?`, become `_`.
pub(crate) fn cp437(name: &str) -> Vec<u8> {
    name.chars()
        .map(|c| match c {
            '?' => b'_',
            c if c.is_ascii() => c as u8,
            c => CP437_HIGH
                .chars()
                .position(|h| h == c)
                .map_or(b'_', |i| 0x80 + i as u8),
        })
        .collect()
}

/// MS-DOS date and time (local fields, here UTC like the rest of the archive); before 1980
/// (or unrepresentable) = 1980-01-01 00:00.
fn dos_time(t: SystemTime) -> (u16, u16) {
    let secs = t.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let Ok(ts) = jiff::Timestamp::from_second(secs as i64) else {
        return (0, (1 << 5) | 1);
    };
    let d = jiff::tz::TimeZone::UTC.to_datetime(ts);
    if d.year() < 1980 || d.year() > 2107 {
        return (0, (1 << 5) | 1);
    }
    let time = ((d.hour() as u16) << 11) | ((d.minute() as u16) << 5) | (d.second() as u16 / 2);
    let date = (((d.year() - 1980) as u16) << 9) | ((d.month() as u16) << 5) | d.day() as u16;
    (time, date)
}

/// One entry as the central directory needs it.
struct Central {
    name: Vec<u8>,
    flags: u16,
    time: u16,
    date: u16,
    crc: u32,
    size: u64,
    offset: u64,
    dir: bool,
    zip64: bool,
}

/// Counts what went through, for the offsets.
struct Counting<W> {
    inner: W,
    pos: u64,
}

impl<W: Write> Write for Counting<W> {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        let n = self.inner.write(b)?;
        self.pos += n as u64;
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

/// Copies `r` to `w`, returning the CRC-32 of what went through.
fn copy_crc(r: &mut impl Read, w: &mut impl Write, buf: &mut [u8]) -> io::Result<u32> {
    let mut h = crc32fast::Hasher::new();
    loop {
        let n = r.read(buf)?;
        if n == 0 {
            return Ok(h.finalize());
        }
        h.update(&buf[..n]);
        w.write_all(&buf[..n])?;
    }
}

pub(crate) fn write_zip<W: Write>(
    opts: ZipOpts,
    items: impl Iterator<Item = WalkItem>,
    w: W,
) -> io::Result<Stats> {
    let mut w = Counting { inner: w, pos: 0 };
    let mut st = Stats::default();
    let mut cd: Vec<Central> = Vec::new();
    // One 256 KiB scratch buffer for every entry, not one per file.
    let mut copy_buf = vec![0u8; 256 << 10];
    for it in items {
        let (name, utf8) = match opts.names {
            ZipNames::Utf8 => (it.rel.as_bytes().to_vec(), !it.rel.is_ascii()),
            ZipNames::Cp437 => (cp437(&it.rel), false),
        };
        let (time, date) = dos_time(it.mtime);
        if it.is_dir {
            let mut name = name;
            name.push(b'/');
            let e = Central {
                name,
                flags: if utf8 { 0x800 } else { 0 },
                time,
                date,
                crc: 0,
                size: 0,
                offset: w.pos,
                dir: true,
                zip64: false,
            };
            local_header(&mut w, &e, false)?;
            cd.push(e);
            st.dirs += 1;
            continue;
        }
        let Some(mut f) = open(&it, &mut st) else {
            continue;
        };
        let len = f.metadata().map_or(it.len, |m| m.len());
        let zip64 = len >= MAX32;
        let mut e = Central {
            name,
            flags: if utf8 { 0x800 } else { 0 } | if opts.crc_first { 0 } else { 0x08 },
            time,
            date,
            crc: 0,
            size: len,
            offset: w.pos,
            dir: false,
            zip64,
        };
        if opts.crc_first {
            e.crc = copy_crc(
                &mut ExactLen::new(&mut f, len),
                &mut io::sink(),
                &mut copy_buf,
            )?;
            f.seek(SeekFrom::Start(0))?;
            local_header(&mut w, &e, true)?;
            let again = copy_crc(&mut ExactLen::new(&mut f, len), &mut w, &mut copy_buf)?;
            if again != e.crc {
                // changed between the two reads: the entry would not verify
                tracing::warn!(
                    rel = it.rel,
                    "zip (crc first): the file changed while being read"
                );
            }
        } else {
            local_header(&mut w, &e, false)?;
            e.crc = copy_crc(&mut ExactLen::new(&mut f, len), &mut w, &mut copy_buf)?;
            // data descriptor
            w.write_all(&0x0807_4b50u32.to_le_bytes())?;
            w.write_all(&e.crc.to_le_bytes())?;
            if zip64 {
                w.write_all(&len.to_le_bytes())?;
                w.write_all(&len.to_le_bytes())?;
            } else {
                w.write_all(&(len as u32).to_le_bytes())?;
                w.write_all(&(len as u32).to_le_bytes())?;
            }
        }
        st.bytes += len;
        st.files += 1;
        cd.push(e);
    }
    central_directory(&mut w, &cd)?;
    w.flush()?;
    Ok(st)
}

/// The local file header. `known`: CRC and sizes are final (else 0 here, in the descriptor).
fn local_header<W: Write>(w: &mut Counting<W>, e: &Central, known: bool) -> io::Result<()> {
    let mut h = Vec::with_capacity(30 + e.name.len() + 20);
    h.extend(0x0403_4b50u32.to_le_bytes());
    h.extend(if e.zip64 { 45u16 } else { 20 }.to_le_bytes());
    h.extend(e.flags.to_le_bytes());
    h.extend(0u16.to_le_bytes()); // stored
    h.extend(e.time.to_le_bytes());
    h.extend(e.date.to_le_bytes());
    h.extend(if known { e.crc } else { 0 }.to_le_bytes());
    // sizes: the real ones when known (or 0xFFFFFFFF + zip64 extra); 0 while streaming, as the
    // spec asks with bit 3 (the zip64 extra then carries zeros too)
    let sz32 = if e.zip64 {
        MAX32 as u32
    } else if known {
        e.size as u32
    } else {
        0
    };
    h.extend(sz32.to_le_bytes());
    h.extend(sz32.to_le_bytes());
    h.extend((e.name.len() as u16).to_le_bytes());
    h.extend(if e.zip64 { 20u16 } else { 0 }.to_le_bytes());
    h.extend(&e.name);
    if e.zip64 {
        let sz = if known { e.size } else { 0 };
        h.extend(1u16.to_le_bytes());
        h.extend(16u16.to_le_bytes());
        h.extend(sz.to_le_bytes());
        h.extend(sz.to_le_bytes());
    }
    w.write_all(&h)
}

fn central_directory<W: Write>(w: &mut Counting<W>, cd: &[Central]) -> io::Result<()> {
    let start = w.pos;
    for e in cd {
        let big_size = e.zip64;
        let big_ofs = e.offset >= MAX32;
        let mut extra = Vec::new();
        if big_size || big_ofs {
            let mut f = Vec::new();
            if big_size {
                f.extend(e.size.to_le_bytes());
                f.extend(e.size.to_le_bytes());
            }
            if big_ofs {
                f.extend(e.offset.to_le_bytes());
            }
            extra.extend(1u16.to_le_bytes());
            extra.extend((f.len() as u16).to_le_bytes());
            extra.extend(f);
        }
        let mut h = Vec::with_capacity(46 + e.name.len() + extra.len());
        h.extend(0x0201_4b50u32.to_le_bytes());
        h.extend(0x031Eu16.to_le_bytes()); // made by: unix, spec 3.0
        h.extend(if big_size || big_ofs { 45u16 } else { 20 }.to_le_bytes());
        h.extend(e.flags.to_le_bytes());
        h.extend(0u16.to_le_bytes());
        h.extend(e.time.to_le_bytes());
        h.extend(e.date.to_le_bytes());
        h.extend(e.crc.to_le_bytes());
        let sz32 = if big_size {
            MAX32 as u32
        } else {
            e.size as u32
        };
        h.extend(sz32.to_le_bytes());
        h.extend(sz32.to_le_bytes());
        h.extend((e.name.len() as u16).to_le_bytes());
        h.extend((extra.len() as u16).to_le_bytes());
        h.extend(0u16.to_le_bytes()); // comment
        h.extend(0u16.to_le_bytes()); // disk
        h.extend(0u16.to_le_bytes()); // internal attributes
        let mode: u32 = if e.dir { 0o40755 } else { 0o100644 };
        h.extend(((mode << 16) | if e.dir { 0x10 } else { 0 }).to_le_bytes());
        h.extend((if big_ofs { MAX32 } else { e.offset } as u32).to_le_bytes());
        h.extend(&e.name);
        h.extend(extra);
        w.write_all(&h)?;
    }
    let (size, n) = (w.pos - start, cd.len() as u64);
    let z64 = n >= 0xFFFF || size >= MAX32 || start >= MAX32;
    if z64 {
        let rec = w.pos;
        let mut h = Vec::with_capacity(76);
        h.extend(0x0606_4b50u32.to_le_bytes());
        h.extend(44u64.to_le_bytes());
        h.extend(0x031Eu16.to_le_bytes());
        h.extend(45u16.to_le_bytes());
        h.extend(0u32.to_le_bytes());
        h.extend(0u32.to_le_bytes());
        h.extend(n.to_le_bytes());
        h.extend(n.to_le_bytes());
        h.extend(size.to_le_bytes());
        h.extend(start.to_le_bytes());
        // locator
        h.extend(0x0706_4b50u32.to_le_bytes());
        h.extend(0u32.to_le_bytes());
        h.extend(rec.to_le_bytes());
        h.extend(1u32.to_le_bytes());
        w.write_all(&h)?;
    }
    let n16 = if z64 { 0xFFFF } else { n as u16 };
    let mut h = Vec::with_capacity(22);
    h.extend(0x0605_4b50u32.to_le_bytes());
    h.extend(0u16.to_le_bytes());
    h.extend(0u16.to_le_bytes());
    h.extend(n16.to_le_bytes());
    h.extend(n16.to_le_bytes());
    h.extend((if z64 { MAX32 } else { size } as u32).to_le_bytes());
    h.extend((if z64 { MAX32 } else { start } as u32).to_le_bytes());
    h.extend(0u16.to_le_bytes());
    w.write_all(&h)
}
