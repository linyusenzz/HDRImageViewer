//! FolderImageIndexCache uses the .NET 10 culture-aware numeric ordering.
//! Windows NLS alone places ordinary Chinese names after Latin ones in zh-CN.
use std::{
    cmp::Ordering,
    ffi::{CStr, CString, OsStr},
    ptr::{self, NonNull},
    sync::LazyLock,
};
use windows::{
    Win32::Globalization::{
        CompareStringEx, GetUserDefaultLocaleName, NORM_IGNORECASE, SORT_DIGITSASNUMBERS,
        U_ZERO_ERROR, UCOL_DEFAULT, UCOL_NUMERIC_COLLATION, UCOL_ON, UCOL_SECONDARY, UCOL_STRENGTH,
        UCollator, ucol_close, ucol_getRules, ucol_getSortKey, ucol_open, ucol_openRules,
        ucol_setAttribute, ucol_strcoll,
    },
    core::{PCSTR, PCWSTR},
};

// Matches .NET 10 System.Globalization.Native pal_collation.c:
// CompareOptions.IgnoreCase sets UCOL_SECONDARY (which would otherwise collapse
// tertiary width & kana distinctions), so .NET appends primary-level custom
// tailoring rules for Hiragana/Katakana and half/fullwidth characters while
// re-equating fullwidth uppercase/lowercase Latin letters.
const HIRAGANA_TO_KATAKANA_OFFSET: u16 = 0x30a1 - 0x3041;
const HIRAGANA_WITHOUT_VOICED: &[u16] = &[
    0x3041, 0x3042, 0x3043, 0x3044, 0x3045, 0x3046, 0x3047, 0x3048, 0x3049, 0x304A, 0x304B, 0x304D,
    0x304F, 0x3051, 0x3053, 0x3055, 0x3057, 0x3059, 0x305B, 0x305D, 0x305F, 0x3061, 0x3063, 0x3064,
    0x3066, 0x3068, 0x306A, 0x306B, 0x306C, 0x306D, 0x306E, 0x306F, 0x3072, 0x3075, 0x3078, 0x307B,
    0x307E, 0x307F, 0x3080, 0x3081, 0x3082, 0x3083, 0x3084, 0x3085, 0x3086, 0x3087, 0x3088, 0x3089,
    0x308A, 0x308B, 0x308C, 0x308D, 0x308E, 0x308F, 0x3090, 0x3091, 0x3092, 0x3093, 0x3095, 0x3096,
    0x309D,
];
const HALF_FULL_LOWER: &[u16] = &[
    // halfwidth characters
    0x0021, 0x0022, 0x0023, 0x0024, 0x0025, 0x0026, 0x0027, 0x0028, 0x0029, 0x002a, 0x002b, 0x002c,
    0x002d, 0x002e, 0x002f, 0x0030, 0x0031, 0x0032, 0x0033, 0x0034, 0x0035, 0x0036, 0x0037, 0x0038,
    0x0039, 0x003a, 0x003b, 0x003c, 0x003d, 0x003e, 0x003f, 0x0040, 0x0041, 0x0042, 0x0043, 0x0044,
    0x0045, 0x0046, 0x0047, 0x0048, 0x0049, 0x004a, 0x004b, 0x004c, 0x004d, 0x004e, 0x004f, 0x0050,
    0x0051, 0x0052, 0x0053, 0x0054, 0x0055, 0x0056, 0x0057, 0x0058, 0x0059, 0x005a, 0x005b, 0x005d,
    0x005e, 0x005f, 0x0060, 0x0061, 0x0062, 0x0063, 0x0064, 0x0065, 0x0066, 0x0067, 0x0068, 0x0069,
    0x006a, 0x006b, 0x006c, 0x006d, 0x006e, 0x006f, 0x0070, 0x0071, 0x0072, 0x0073, 0x0074, 0x0075,
    0x0076, 0x0077, 0x0078, 0x0079, 0x007a, 0x007b, 0x007c, 0x007d, 0x007e, 0x00a2, 0x00a3, 0x00ac,
    0x00af, 0x00a6, 0x00a5, 0x20a9, // fullwidth characters
    0x3002, 0x300c, 0x300d, 0x3001, 0x30fb, 0x30f2, 0x30a1, 0x30a3, 0x30a5, 0x30a7, 0x30a9, 0x30e3,
    0x30e5, 0x30e7, 0x30c3, 0x30a2, 0x30a4, 0x30a6, 0x30a8, 0x30aa, 0x30ab, 0x30ad, 0x30af, 0x30b1,
    0x30b3, 0x30b5, 0x30b7, 0x30b9, 0x30bb, 0x30bd, 0x30bf, 0x30c1, 0x30c4, 0x30c6, 0x30c8, 0x30ca,
    0x30cb, 0x30cc, 0x30cd, 0x30ce, 0x30cf, 0x30d2, 0x30d5, 0x30d8, 0x30db, 0x30de, 0x30df, 0x30e0,
    0x30e1, 0x30e2, 0x30e4, 0x30e6, 0x30e8, 0x30e9, 0x30ea, 0x30eb, 0x30ec, 0x30ed, 0x30ef, 0x30f3,
    0x3164, 0x3131, 0x3132, 0x3133, 0x3134, 0x3135, 0x3136, 0x3137, 0x3138, 0x3139, 0x313a, 0x313b,
    0x313c, 0x313d, 0x313e, 0x313f, 0x3140, 0x3141, 0x3142, 0x3143, 0x3144, 0x3145, 0x3146, 0x3147,
    0x3148, 0x3149, 0x314a, 0x314b, 0x314c, 0x314d, 0x314e, 0x314f, 0x3150, 0x3151, 0x3152, 0x3153,
    0x3154, 0x3155, 0x3156, 0x3157, 0x3158, 0x3159, 0x315a, 0x315b, 0x315c, 0x315d, 0x315e, 0x315f,
    0x3160, 0x3161, 0x3162, 0x3163,
];
const HALF_FULL_HIGHER: &[u16] = &[
    // fullwidth characters
    0xff01, 0xff02, 0xff03, 0xff04, 0xff05, 0xff06, 0xff07, 0xff08, 0xff09, 0xff0a, 0xff0b, 0xff0c,
    0xff0d, 0xff0e, 0xff0f, 0xff10, 0xff11, 0xff12, 0xff13, 0xff14, 0xff15, 0xff16, 0xff17, 0xff18,
    0xff19, 0xff1a, 0xff1b, 0xff1c, 0xff1d, 0xff1e, 0xff1f, 0xff20, 0xff21, 0xff22, 0xff23, 0xff24,
    0xff25, 0xff26, 0xff27, 0xff28, 0xff29, 0xff2a, 0xff2b, 0xff2c, 0xff2d, 0xff2e, 0xff2f, 0xff30,
    0xff31, 0xff32, 0xff33, 0xff34, 0xff35, 0xff36, 0xff37, 0xff38, 0xff39, 0xff3a, 0xff3b, 0xff3d,
    0xff3e, 0xff3f, 0xff40, 0xff41, 0xff42, 0xff43, 0xff44, 0xff45, 0xff46, 0xff47, 0xff48, 0xff49,
    0xff4a, 0xff4b, 0xff4c, 0xff4d, 0xff4e, 0xff4f, 0xff50, 0xff51, 0xff52, 0xff53, 0xff54, 0xff55,
    0xff56, 0xff57, 0xff58, 0xff59, 0xff5a, 0xff5b, 0xff5c, 0xff5d, 0xff5e, 0xffe0, 0xffe1, 0xffe2,
    0xffe3, 0xffe4, 0xffe5, 0xffe6, // halfwidth characters
    0xff61, 0xff62, 0xff63, 0xff64, 0xff65, 0xff66, 0xff67, 0xff68, 0xff69, 0xff6a, 0xff6b, 0xff6c,
    0xff6d, 0xff6e, 0xff6f, 0xff71, 0xff72, 0xff73, 0xff74, 0xff75, 0xff76, 0xff77, 0xff78, 0xff79,
    0xff7a, 0xff7b, 0xff7c, 0xff7d, 0xff7e, 0xff7f, 0xff80, 0xff81, 0xff82, 0xff83, 0xff84, 0xff85,
    0xff86, 0xff87, 0xff88, 0xff89, 0xff8a, 0xff8b, 0xff8c, 0xff8d, 0xff8e, 0xff8f, 0xff90, 0xff91,
    0xff92, 0xff93, 0xff94, 0xff95, 0xff96, 0xff97, 0xff98, 0xff99, 0xff9a, 0xff9b, 0xff9c, 0xff9d,
    0xffa0, 0xffa1, 0xffa2, 0xffa3, 0xffa4, 0xffa5, 0xffa6, 0xffa7, 0xffa8, 0xffa9, 0xffaa, 0xffab,
    0xffac, 0xffad, 0xffae, 0xffaf, 0xffb0, 0xffb1, 0xffb2, 0xffb3, 0xffb4, 0xffb5, 0xffb6, 0xffb7,
    0xffb8, 0xffb9, 0xffba, 0xffbb, 0xffbc, 0xffbd, 0xffbe, 0xffc2, 0xffc3, 0xffc4, 0xffc5, 0xffc6,
    0xffc7, 0xffca, 0xffcb, 0xffcc, 0xffcd, 0xffce, 0xffcf, 0xffd2, 0xffd3, 0xffd4, 0xffd5, 0xffd6,
    0xffd7, 0xffda, 0xffdb, 0xffdc,
];
const _: () = assert!(HALF_FULL_LOWER.len() == HALF_FULL_HIGHER.len());

fn needs_escape(ch: u16) -> bool {
    matches!(ch, 0x21..=0x2f | 0x3a..=0x40 | 0x5b..=0x60 | 0x7b..=0x7e)
}

fn build_rules(base: &[u16]) -> Vec<u16> {
    let mut rules = Vec::with_capacity(
        base.len() + HIRAGANA_WITHOUT_VOICED.len() * 4 + HALF_FULL_LOWER.len() * 5 + 26 * 4 + 4,
    );
    rules.extend_from_slice(base);
    for &h in HIRAGANA_WITHOUT_VOICED {
        rules.extend_from_slice(&[b'&' as u16, h, b'<' as u16, h + HIRAGANA_TO_KATAKANA_OFFSET]);
    }
    for (&lo, &hi) in HALF_FULL_LOWER.iter().zip(HALF_FULL_HIGHER) {
        rules.push(b'&' as u16);
        if needs_escape(lo) {
            rules.push(b'\\' as u16);
        }
        rules.extend_from_slice(&[lo, b'<' as u16, hi]);
    }
    for ch in 0xFF21u16..=0xFF3Au16 {
        rules.extend_from_slice(&[b'&' as u16, ch + (0xFF41 - 0xFF21), b'=' as u16, ch]);
    }
    // Terminator rule matching .NET pal_collation.c so ICU applies the last entry.
    rules.extend_from_slice(&[b'&' as u16, b'a' as u16, b'=' as u16, b'a' as u16]);
    rules
}

// Share one compiled immutable ICU collator across threads (matching .NET's
// SortHandle): ucol_strcoll is thread-safe on a const UCollator once configured.
static CURRENT: LazyLock<Order> = LazyLock::new(|| Order::user().unwrap_or(Order(None)));

pub(super) fn current() -> &'static Order {
    &CURRENT
}

pub(super) struct Order(Option<NonNull<UCollator>>);

// SAFETY: Order never mutates the collator after construction, and ICU
// ucol_strcoll is thread-safe for concurrent read-only calls on a const handle.
unsafe impl Send for Order {}
unsafe impl Sync for Order {}

impl Drop for Order {
    fn drop(&mut self) {
        if let Some(collator) = self.0 {
            // SAFETY: this struct owns the handle returned by ucol_open / ucol_openRules.
            unsafe { ucol_close(collator.as_ptr()) }
        }
    }
}

impl Order {
    fn user() -> Option<Self> {
        let mut locale = [0u16; 85]; // LOCALE_NAME_MAX_LENGTH, including the terminator
        let count = unsafe { GetUserDefaultLocaleName(&mut locale) };
        let chars = locale.get(..usize::try_from(count - 1).ok()?)?;
        let name = CString::new(String::from_utf16(chars).ok()?).ok()?;
        Self::open(&name)
    }

    fn open(locale: &CStr) -> Option<Self> {
        let mut status = U_ZERO_ERROR;
        // SAFETY: locale is NUL-terminated. Keep ownership even when setting
        // the options fails. Negative ICU status codes are warnings.
        unsafe {
            let base = NonNull::new(ucol_open(PCSTR(locale.as_ptr().cast()), &mut status))?;
            let base = Self(Some(base));
            if status.0 > 0 {
                return None;
            }
            let collator = Self::with_dotnet_rules(base.0.unwrap().as_ptr()).unwrap_or(base);
            let mut attr_status = U_ZERO_ERROR;
            let ptr = collator.0.unwrap().as_ptr();
            ucol_setAttribute(ptr, UCOL_STRENGTH, UCOL_SECONDARY, &mut attr_status);
            ucol_setAttribute(ptr, UCOL_NUMERIC_COLLATION, UCOL_ON, &mut attr_status);
            (attr_status.0 <= 0).then_some(collator)
        }
    }

    unsafe fn with_dotnet_rules(base: *const UCollator) -> Option<Self> {
        let mut base_len = 0i32;
        // SAFETY: base is a live collator opened by ucol_open.
        let base_ptr = unsafe { ucol_getRules(base, &mut base_len) };
        let base_rules = if !base_ptr.is_null() && base_len > 0 {
            unsafe { std::slice::from_raw_parts(base_ptr, base_len as usize) }
        } else {
            &[]
        };
        let rules = build_rules(base_rules);
        let rules_len = i32::try_from(rules.len()).ok()?;
        let mut status = U_ZERO_ERROR;
        let collator = NonNull::new(unsafe {
            ucol_openRules(
                rules.as_ptr(),
                rules_len,
                UCOL_DEFAULT,
                UCOL_SECONDARY,
                ptr::null_mut(),
                &mut status,
            )
        })?;
        let order = Self(Some(collator));
        (status.0 <= 0).then_some(order)
    }

    pub(super) fn sort_key(&self, name: &OsStr) -> Option<Vec<u8>> {
        let collator = self.0?;
        let mut wide = [0; 260];
        let name = super::wide_name(name, &mut wide);
        let write = |output: &mut [u8]| {
            // SAFETY: ICU receives the live UTF-16 slice and the full size of
            // the output allocation. The returned size includes the NUL.
            unsafe {
                ucol_getSortKey(
                    collator.as_ptr(),
                    name.as_ptr(),
                    name.len() as i32,
                    output.as_mut_ptr(),
                    output.len() as i32,
                )
            }
        };
        let mut buf = [0; 260];
        let size = write(&mut buf);
        if size <= 0 {
            return None;
        }
        if let Some(key) = buf.get(..size as usize) {
            return Some(key.to_vec());
        }
        let mut key = vec![0; size as usize];
        (write(&mut key) == size).then_some(key)
    }

    pub(super) fn compare(&self, a: &OsStr, b: &OsStr) -> Ordering {
        let mut left = [0; 260];
        let mut right = [0; 260];
        let a = super::wide_name(a, &mut left);
        let b = super::wide_name(b, &mut right);
        // SAFETY: both filenames are live UTF-16 buffers. Their lengths are
        // bounded by the Windows path limit. NLS handles ICU setup failures.
        let result = unsafe {
            match self.0 {
                Some(collator) => {
                    ucol_strcoll(
                        collator.as_ptr(),
                        a.as_ptr(),
                        a.len() as i32,
                        b.as_ptr(),
                        b.len() as i32,
                    )
                    .0
                }
                None => {
                    CompareStringEx(
                        PCWSTR::null(),
                        NORM_IGNORECASE | SORT_DIGITSASNUMBERS,
                        &a,
                        &b,
                        None,
                        None,
                        None,
                    )
                    .0 - 2
                }
            }
        };
        match result {
            -1 => Ordering::Less,
            1 => Ordering::Greater,
            // Resolve equal numeric values (01 and 1) by ordinal UTF-16.
            _ => a[..].cmp(&b[..]),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::windows::ffi::OsStrExt;

    fn sorted(order: &Order, names: &[&str]) -> Vec<String> {
        let mut values: Vec<_> = names.iter().map(OsStr::new).collect();
        values.sort_unstable_by(|a, b| order.compare(a, b));
        values
            .iter()
            .map(|s| s.to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn mixed_script_digits_and_punctuation_match_release_cultures() {
        // CultureInfo.CompareInfo.Compare(IgnoreCase | NumericOrdering)
        // with FolderImageIndexCache's ordinal tie break in .NET 10.
        let zh = [
            "_1.png",
            "1.png",
            "2.png",
            "国.png",
            "中.png",
            "a (2).png",
            "A.png",
            "ä.png",
            "a02.png",
            "a2.png",
            "a10.png",
            "A图.png",
            "IMG 1.png",
            "IMG_1.png",
            "IMG-1.png",
            "IMG.png",
            "IMG(1).png",
            "IMG1.png",
            "Z.png",
        ];
        let mut reversed = zh;
        reversed.reverse();
        assert_eq!(sorted(&Order::open(c"zh-CN").unwrap(), &reversed), zh);
        let mut en = zh.to_vec();
        en.drain(3..5);
        en.extend(["中.png", "国.png"]);
        assert_eq!(sorted(&Order::open(c"en-US").unwrap(), &reversed), en);
    }

    #[test]
    fn fullwidth_and_japanese_kana_match_dotnet_ignore_case_numeric_ordering() {
        for locale in [c"zh-CN", c"en-US"] {
            let order = Order::open(locale).unwrap();
            let cmp = |a: &str, b: &str| order.compare(OsStr::new(a), OsStr::new(b));
            // Exact .NET 10 CompareOptions.IgnoreCase | NumericOrdering pairs.
            assert_eq!(cmp("アa.png", "あb.png"), Ordering::Greater, "{locale:?}");
            assert_eq!(cmp("あ_2.png", "ア_1.png"), Ordering::Less, "{locale:?}");
            assert_eq!(cmp("（1）.png", "(2).png"), Ordering::Greater, "{locale:?}");
            assert_eq!(cmp("Ａb.png", "ac.png"), Ordering::Greater, "{locale:?}");
            assert_eq!(cmp("Ａ1.png", "a2.png"), Ordering::Greater, "{locale:?}");
            // Fullwidth Latin remains case-insensitive while sorting after halfwidth.
            assert_eq!(cmp("Ａb.png", "ａa.png"), Ordering::Greater, "{locale:?}");
            assert_eq!(cmp("Ａa.png", "ａb.png"), Ordering::Less, "{locale:?}");
            assert_eq!(cmp("Ａ2.png", "Ａ10.png"), Ordering::Less, "{locale:?}");
            // Combined list matches .NET 10 output verbatim.
            let expected = [
                "(2).png",
                "（1）.png",
                "（2）.png",
                "（10）.png",
                "a2.png",
                "ac.png",
                "Ａ1.png",
                "Ａ02.png",
                "Ａ2.png",
                "Ａ10.png",
                "Ａb.png",
                "ａb.png",
                "あ_2.png",
                "あ.png",
                "あb.png",
                "ア_1.png",
                "ア.png",
                "アa.png",
                "ｧ.png",
            ];
            let mut reversed = expected;
            reversed.reverse();
            assert_eq!(sorted(&order, &reversed), expected, "{locale:?}");
        }
    }

    #[test]
    fn fallback_retains_numeric_ordering() {
        assert_eq!(Order(None).sort_key(OsStr::new("a.png")), None);
        assert_eq!(
            sorted(&Order(None), &["A10.jpg", "a1.jpg", "A2.jpg"]),
            ["a1.jpg", "A2.jpg", "A10.jpg"]
        );
    }

    #[test]
    fn keys_and_direct_comparisons_agree_including_utf16_ties() {
        let large = format!("{}.png", "界".repeat(320));
        let names = [
            "A1.png",
            "a1.png",
            "a01.png",
            "A10.png",
            "Ａ2.png",
            "ア.png",
            "あ.png",
            "图.png",
            "é.png",
            "e\u{301}.png",
            "🙂.png",
            "\u{e000}.png",
            &large,
        ]
        .map(OsStr::new);
        for locale in [c"zh-CN", c"en-US"] {
            let order = Order::open(locale).unwrap();
            let keys = names.map(|name| order.sort_key(name).unwrap());
            assert!(keys.last().unwrap().len() > 260);
            for (a, ka) in names.iter().zip(&keys) {
                for (b, kb) in names.iter().zip(&keys) {
                    let result = ka
                        .cmp(kb)
                        .then_with(|| a.encode_wide().cmp(b.encode_wide()));
                    assert_eq!(result, order.compare(a, b), "{locale:?} {a:?} {b:?}");
                }
            }
        }
    }
}
