use super::Disk;
/// The largest catalog a bank holds: 1.4375 MiB on the handset
/// (package_catalog), 1.9375 MiB on both QEMU architectures (large_catalog)
/// (image/packages/package_format.py HANDSET_LIMIT and QEMU_LIMIT,
/// supervisor.c CATALOG_LIMIT, emmc.rs PackageDisk::COUNT = 2 * BANK).
#[cfg(package_catalog)]
pub const LIMIT: usize = 0x170000;
#[cfg(all(large_catalog, not(package_catalog)))]
pub const LIMIT: usize = 0x1f0000;
#[cfg(not(any(package_catalog, large_catalog)))]
pub const LIMIT: usize = 1024 * 1024;
/// A bank: its descriptor sector, then LIMIT bytes of sectors.
pub const BANK: usize = 1 + LIMIT / 512;
fn sum(b: &[u8]) -> u32 { crate::journal::crc32(b) }
fn word(b: &[u8], i: usize) -> u32 {
    u32::from_le_bytes(b[i..i + 4].try_into().unwrap())
}
#[derive(Clone, Copy)]
struct Entry {
    generation: u32,
    length: usize,
    crc: u32,
}
fn entries(d: &mut Disk) -> Result<[Option<Entry>; 2], ()> {
    let mut out = [None; 2];
    for (i, item) in out.iter_mut().enumerate() {
        let b = d.read(i * BANK)?;
        let length = word(&b, 8) as usize;
        if &b[..4] == b"VOL1" && (16..=LIMIT).contains(&length) && word(&b, 16) == sum(&b[..16]) {
            *item = Some(Entry {
                generation: word(&b, 4),
                length,
                crc: word(&b, 12),
            });
        }
    }
    Ok(out)
}
fn newest(records: &[Option<Entry>; 2]) -> usize {
    (records[1].map(|r| r.generation) > records[0].map(|r| r.generation)) as usize
}
#[no_mangle]
unsafe extern "C" fn volume_load(ptr: *mut u8) -> u32 {
    let Some(mut d) = Disk::open() else { return 0 };
    let Ok(records) = entries(&mut d) else {
        return 0;
    };
    let first = newest(&records);
    for index in [first, 1 - first] {
        let Some(record) = records[index] else {
            continue;
        };
        let dest = core::slice::from_raw_parts_mut(ptr, record.length);
        let mut good = true;
        for (n, chunk) in dest.chunks_mut(512).enumerate() {
            let Ok(sector) = d.read(index * BANK + 1 + n) else {
                good = false;
                break;
            };
            chunk.copy_from_slice(&sector[..chunk.len()]);
        }
        if good && sum(dest) == record.crc {
            return index as u32 + 1;
        }
    }
    0
}
pub(super) unsafe fn commit_bank(ptr: *const u8, length: usize, active: u32) -> u32 {
    if !(16..=LIMIT).contains(&length) {
        return 0;
    }
    let Some(mut d) = Disk::open() else {
        return 0;
    };
    if d.sectors < 2 * BANK {
        return 0;
    }
    let Ok(records) = entries(&mut d) else {
        return 0;
    };
    let first = newest(&records);
    let Some(generation) = records[first].map_or(0, |r| r.generation).checked_add(1) else {
        return 0;
    };
    let index = if active == 1 {
        1
    } else if active == 2 {
        0
    } else {
        1 - first
    };
    let data = core::slice::from_raw_parts(ptr, length);
    // The checksum of the bytes as they went to the disk. If the source
    // reads differently afterwards (memory the writer saw without the
    // owner's caches), the sectors and the checksum would disagree and the
    // loader would refuse the bank at the next boot: commit nothing.
    let mut written = !0u32;
    for (n, chunk) in data.chunks(512).enumerate() {
        let mut sector = [0; 512];
        sector[..chunk.len()].copy_from_slice(chunk);
        written = crate::journal::crc_update(written, &sector[..chunk.len()]);
        if d.write(index * BANK + 1 + n, &mut sector).is_err() {
            return 0;
        }
    }
    let crc = sum(data);
    if !written != crc || d.flush().is_err() {
        return 0;
    }
    let mut h = [0; 512];
    h[..4].copy_from_slice(b"VOL1");
    for (i, v) in [generation, length as u32, crc]
        .into_iter()
        .enumerate()
    {
        h[4 * (i + 1)..4 * (i + 2)].copy_from_slice(&v.to_le_bytes());
    }
    let signature = sum(&h[..16]);
    h[16..20].copy_from_slice(&signature.to_le_bytes());
    if d.commit(index * BANK, &mut h).is_ok() { index as u32 + 1 } else { 0 }
}
#[no_mangle]
unsafe extern "C" fn volume_commit(ptr:*const u8,length:usize,active:u32)->bool {
    commit_bank(ptr,length,active)!=0
}
#[no_mangle]
extern "C" fn volume_reject(bank: u32) -> bool {
    (1..=2).contains(&bank)
        && Disk::open()
            .is_some_and(|mut d| d.commit((bank as usize - 1) * BANK, &mut [0; 512]).is_ok())
}
