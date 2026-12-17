//! Read only the active target of the viewer's monitor. A duplicate display
//! path or missing metadata must not import another screen's brightness.
use super::*;
use windows::Devices::Display::{DisplayMonitor, DisplayMonitorDescriptorKind};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Limits {
    pub peak: f32,
    pub sustained: Option<f32>,
}

pub(super) fn read(target: DISPLAYCONFIG_PATH_TARGET_INFO) -> Option<Limits> {
    parse(&descriptor(target)?)
}

pub(super) fn descriptor(
    target: DISPLAYCONFIG_PATH_TARGET_INFO,
) -> Option<windows::core::Array<u8>> {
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
    let id = windows::core::HSTRING::from_wide(&name.monitorDevicePath[..end]);
    let _apt = crate::files::actions::Apartment::enter().ok()?;
    let monitor = DisplayMonitor::FromInterfaceIdAsync(&id)
        .ok()?
        .join()
        .ok()?;
    monitor
        .GetDescriptor(DisplayMonitorDescriptorKind::Edid)
        .ok()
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
}
