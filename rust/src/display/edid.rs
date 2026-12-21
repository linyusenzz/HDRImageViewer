//! Read only the active target of the viewer's monitor. A duplicate display
//! path or missing metadata must not import another screen's brightness.
use super::*;
use std::{collections::BTreeMap, ptr, sync::Mutex};
use windows::Devices::Display::{DisplayMonitor, DisplayMonitorDescriptorKind};

const HKEY_LOCAL_MACHINE: isize = 0x8000_0002u32 as i32 as isize;
const KEY_QUERY_VALUE: u32 = 0x0001;
const REG_BINARY: u32 = 3;
const MAX_EDID_BYTES: u32 = 128 * 256;

#[link(name = "advapi32")]
unsafe extern "system" {
    fn RegOpenKeyExW(
        hkey: isize,
        subkey: *const u16,
        options: u32,
        desired: u32,
        result: *mut isize,
    ) -> i32;
    fn RegQueryValueExW(
        hkey: isize,
        value_name: *const u16,
        reserved: *const u32,
        kind: *mut u32,
        data: *mut u8,
        len: *mut u32,
    ) -> i32;
    fn RegCloseKey(hkey: isize) -> i32;
}

struct RegKey(isize);
impl Drop for RegKey {
    fn drop(&mut self) {
        // SAFETY: handle was opened by RegOpenKeyExW and is owned by this guard.
        unsafe {
            RegCloseKey(self.0);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Limits {
    pub peak: f32,
    pub sustained: Option<f32>,
}

#[derive(Default)]
struct Cache {
    generation: u64,
    limits: BTreeMap<Vec<u16>, Limits>,
}

static CACHE: Mutex<Cache> = Mutex::new(Cache {
    generation: 0,
    limits: BTreeMap::new(),
});

impl Cache {
    fn clear(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.limits.clear();
    }
}

pub(super) fn invalidate() {
    CACHE.lock().unwrap_or_else(|e| e.into_inner()).clear();
}

fn cached(
    cache: &Mutex<Cache>,
    path: Vec<u16>,
    lookup: impl FnOnce(&[u16]) -> Option<Limits>,
) -> Option<Limits> {
    let generation = {
        let cache = cache.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(limits) = cache.limits.get(&path) {
            return Some(*limits);
        }
        cache.generation
    };
    // Never hold the lock across a WinRT/registry query. A display change
    // can invalidate an in-flight lookup even if the device path is reused.
    let limits = lookup(&path)?;
    let mut cache = cache.lock().unwrap_or_else(|e| e.into_inner());
    if cache.generation != generation {
        return None;
    }
    cache.limits.insert(path, limits);
    Some(limits)
}

pub(super) fn read(target: DISPLAYCONFIG_PATH_TARGET_INFO) -> Option<Limits> {
    cached(&CACHE, monitor_path(target)?, |path| {
        parse(&descriptor(path)?)
    })
}

pub(super) fn monitor_path(target: DISPLAYCONFIG_PATH_TARGET_INFO) -> Option<Vec<u16>> {
    let mut name = DISPLAYCONFIG_TARGET_DEVICE_NAME {
        header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
            r#type: DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME,
            size: size_of::<DISPLAYCONFIG_TARGET_DEVICE_NAME>() as u32,
            adapterId: target.adapterId,
            id: target.id,
        },
        ..Default::default()
    };
    if unsafe { DisplayConfigGetDeviceInfo(&mut name.header) } != 0 {
        return None;
    }
    let end = name.monitorDevicePath.iter().position(|&c| c == 0)?;
    if end == 0 {
        return None;
    }
    Some(name.monitorDevicePath[..end].to_vec())
}

pub(super) fn descriptor(path: &[u16]) -> Option<Vec<u8>> {
    if let Some(bytes) = winrt_descriptor(path)
        && !bytes.is_empty()
    {
        return Some(bytes);
    }
    registry_descriptor(&String::from_utf16_lossy(path))
}

fn winrt_descriptor(path: &[u16]) -> Option<Vec<u8>> {
    let id = windows::core::HSTRING::from_wide(path);
    let _apt = crate::files::actions::Apartment::enter().ok()?;
    let monitor = DisplayMonitor::FromInterfaceIdAsync(&id)
        .ok()?
        .join()
        .ok()?;
    let bytes = monitor
        .GetDescriptor(DisplayMonitorDescriptorKind::Edid)
        .ok()?;
    Some(bytes.to_vec())
}

// Parse strictly from DISPLAYCONFIG_TARGET_DEVICE_NAME.monitorDevicePath
// (`\\?\DISPLAY#<id>#<instance>#{guid}`) into the exact active monitor's
// Registry key so there is zero cross-monitor bleed and no blind scanning.
fn registry_key_from_device_path(device_path: &str) -> Option<String> {
    let body = device_path
        .strip_prefix(r"\\?\")
        .or_else(|| device_path.strip_prefix(r"\??\"))?;
    let mut parts = body.split('#');
    let class = parts.next()?;
    let id = parts.next()?;
    let instance = parts.next()?;
    let guid = parts.next()?;
    if parts.next().is_some() || !class.eq_ignore_ascii_case("DISPLAY") {
        return None;
    }
    let safe_segment = |s: &str| {
        !s.is_empty()
            && !s.contains("..")
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'&' | b'_' | b'-' | b'.'))
    };
    if !safe_segment(id)
        || !safe_segment(instance)
        || !guid.starts_with('{')
        || !guid.ends_with('}')
        || guid.len() < 3
    {
        return None;
    }
    Some(format!(
        r"SYSTEM\CurrentControlSet\Enum\DISPLAY\{id}\{instance}\Device Parameters"
    ))
}

fn registry_descriptor(device_path: &str) -> Option<Vec<u8>> {
    let subkey = registry_key_from_device_path(device_path)?;
    let subkey_wide: Vec<u16> = subkey.encode_utf16().chain(Some(0)).collect();
    let value_wide: Vec<u16> = "EDID".encode_utf16().chain(Some(0)).collect();
    let mut handle = 0isize;
    // SAFETY: subkey_wide is NUL-terminated UTF-16; handle is closed by RegKey::drop.
    if unsafe {
        RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            subkey_wide.as_ptr(),
            0,
            KEY_QUERY_VALUE,
            &mut handle,
        )
    } != 0
    {
        return None;
    }
    let key = RegKey(handle);
    let mut kind = 0u32;
    let mut len = 0u32;
    // SAFETY: querying value size with a null data pointer is safe.
    if unsafe {
        RegQueryValueExW(
            key.0,
            value_wide.as_ptr(),
            ptr::null(),
            &mut kind,
            ptr::null_mut(),
            &mut len,
        )
    } != 0
        || kind != REG_BINARY
        || !(128..=MAX_EDID_BYTES).contains(&len)
    {
        return None;
    }
    let mut buf = vec![0u8; len as usize];
    // SAFETY: buf has capacity and length `len` matching the inout length parameter.
    if unsafe {
        RegQueryValueExW(
            key.0,
            value_wide.as_ptr(),
            ptr::null(),
            &mut kind,
            buf.as_mut_ptr(),
            &mut len,
        )
    } != 0
        || kind != REG_BINARY
    {
        return None;
    }
    buf.truncate(len as usize);
    Some(buf)
}

fn luminance(code: u8) -> Option<f32> {
    (code != 0).then(|| 50. * (code as f32 / 32.).exp2())
}

fn parse(bytes: &[u8]) -> Option<Limits> {
    let mut blocks = bytes.as_chunks::<128>().0.iter();
    let base = blocks.next()?;
    let valid = |block: &[u8]| block.iter().copied().fold(0u8, u8::wrapping_add) == 0;
    if base[..8] != [0, 255, 255, 255, 255, 255, 255, 0] || !valid(base) {
        return None;
    }
    for block in blocks.take(base[126] as usize) {
        if block[0] != 2 || !valid(block) {
            continue;
        }
        // CTA-861 data blocks end before the detailed timings or checksum.
        let end = match block[2] {
            0 => 127,
            n @ 4..=127 => n as usize,
            _ => continue,
        };
        let mut data = &block[4..end];
        while let Some((&header, rest)) = data.split_first() {
            let Some((payload, next)) = rest.split_at_checked((header & 31) as usize) else {
                break;
            };
            data = next;
            if header >> 5 == 7
                && let [0x06, _, _, peak, optional @ ..] = payload
                && let Some(peak) = luminance(*peak)
            {
                let sustained = optional.first().copied().and_then(luminance);
                return Some(Limits { peak, sustained });
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(block: &mut [u8]) {
        block[127] = 0u8.wrapping_sub(block[..127].iter().copied().fold(0u8, u8::wrapping_add));
    }

    fn fixture() -> [u8; 384] {
        let mut data = [0; 384];
        data[1..7].fill(255);
        data[126] = 2;
        check(&mut data);
        let block = &mut data[256..];
        block[..12].copy_from_slice(&[2, 3, 12, 0, 0x21, 1, 0xe5, 6, 4, 1, 128, 64]);
        check(block);
        data
    }

    #[test]
    fn limits_cache_is_per_path_and_rejects_stale_reads_after_display_change() {
        let cache = Mutex::new(Cache::default());
        let limits = parse(&fixture());
        assert_eq!(cached(&cache, vec![1], |_| None), None);
        assert_eq!(cached(&cache, vec![1], |_| limits), limits);
        assert_eq!(cached(&cache, vec![1], |_| panic!("cache miss")), limits);
        assert_eq!(
            cached(&cache, vec![2], |_| {
                cache.lock().unwrap().clear();
                limits
            }),
            None
        );
        for path in [1, 2] {
            assert_eq!(cached(&cache, vec![path], |_| None), None);
        }
    }

    #[test]
    fn hdr_block_in_second_extension_with_optional_average() {
        let mut data = fixture();
        assert_eq!(
            parse(&data),
            Some(Limits {
                peak: 800.,
                sustained: Some(200.)
            })
        );
        data[262] = 0xe4;
        check(&mut data[256..]);
        assert_eq!(
            parse(&data),
            Some(Limits {
                peak: 800.,
                sustained: None
            })
        );
        data[266] = 0;
        check(&mut data[256..]);
        assert_eq!(parse(&data), None);
    }

    #[test]
    fn ignore_truncation_bad_checksum_and_timing_bytes() {
        let mut data = fixture();
        for length in 0..data.len() {
            assert_eq!(parse(&data[..length]), None);
        }
        data[266] ^= 1;
        assert_eq!(parse(&data), None);
        data[258] = 11;
        check(&mut data[256..]);
        assert_eq!(parse(&data), None);
        data[258] = 128;
        check(&mut data[256..]);
        assert_eq!(parse(&data), None);
    }

    #[test]
    fn device_path_parses_strictly_to_active_monitor_registry_key() {
        assert_eq!(
            registry_key_from_device_path(
                r"\\?\DISPLAY#MSI4CD7#5&25dc0e2c&0&UID4353#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}"
            ),
            Some(
                r"SYSTEM\CurrentControlSet\Enum\DISPLAY\MSI4CD7\5&25dc0e2c&0&UID4353\Device Parameters"
                    .to_owned()
            )
        );
        assert_eq!(
            registry_key_from_device_path(
                r"\??\display#DEL41C6#1&28a6823a&1&UID256#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}"
            ),
            Some(
                r"SYSTEM\CurrentControlSet\Enum\DISPLAY\DEL41C6\1&28a6823a&1&UID256\Device Parameters"
                    .to_owned()
            )
        );
        for invalid in [
            "",
            r"DISPLAY#MSI4CD7#5&25dc0e2c&0&UID4353#{guid}",
            r"\\?\PCI#VEN_10DE#1234#{guid}",
            r"\\?\DISPLAY##5&25dc0e2c&0&UID4353#{guid}",
            r"\\?\DISPLAY#MSI4CD7##{guid}",
            r"\\?\DISPLAY#..\MSI#5&25dc0e2c#{guid}",
            r"\\?\DISPLAY#MSI4CD7#..\evil#{guid}",
            r"\\?\DISPLAY#MSI4CD7#5&25dc0e2c#not-a-guid",
            r"\\?\DISPLAY#MSI4CD7#5&25dc0e2c#{guid}#extra",
        ] {
            assert_eq!(
                registry_key_from_device_path(invalid),
                None,
                "must reject {invalid:?}"
            );
        }
    }
}
