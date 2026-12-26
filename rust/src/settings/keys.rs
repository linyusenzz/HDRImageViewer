use windows_reactor::{InputModifiers, KeyEventInfo};

// The on-disk order is stable. Zero means no alternate shortcut.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shortcuts(pub [u16; 12]);

impl Default for Shortcuts {
    fn default() -> Self {
        Self([67, 76, 66, 73, 71, 70, 0, 0, 0, 0, 0, 0])
    }
}

impl Shortcuts {
    const SHIFT: u16 = 0x100;
    const CTRL: u16 = 0x200;
    pub fn chord(key: KeyEventInfo) -> Option<u16> {
        let mods = key.modifiers;
        if mods.contains(InputModifiers::ALT)
            || mods.contains(InputModifiers::WINDOWS)
            || key.key.0 > 255
        {
            return None;
        }
        let mut chord = key.key.0 as u16;
        if mods.contains(InputModifiers::CONTROL) {
            chord |= Self::CTRL;
        }
        if mods.contains(InputModifiers::SHIFT) {
            chord |= Self::SHIFT;
        }
        Self::valid(chord).then_some(chord)
    }
    fn valid(chord: u16) -> bool {
        if chord & !0x3ff != 0 {
            return false;
        }
        let vk = chord as u8;
        // Keep editing, system and built-in command shortcuts available.
        if chord & Self::CTRL != 0 && b"ACEOSVXYZ".contains(&vk) {
            return false;
        }
        vk.is_ascii_uppercase() || matches!(vk, 0x70..=0x7b) && !matches!(vk, 0x74 | 0x7a)
    }
    pub fn label(self, index: usize) -> String {
        let chord = self.0[index];
        if chord == 0 {
            return "—".into();
        }
        let mut s = String::new();
        if chord & Self::CTRL != 0 {
            s.push_str("Ctrl+");
        }
        if chord & Self::SHIFT != 0 {
            s.push_str("Shift+");
        }
        let vk = chord as u8;
        if vk >= 0x70 {
            s.push_str(&format!("F{}", vk - 0x6f));
        } else {
            s.push(char::from(vk));
        }
        s
    }
    pub(super) fn encode(self) -> String {
        self.0.map(|v| v.to_string()).join(",")
    }
    pub(super) fn parse(s: &str) -> Option<Self> {
        let mut out = Self::default();
        let mut values = s.split(',');
        for i in 0..out.0.len() {
            let v = values.next()?.parse().ok()?;
            if v != 0 && (!Self::valid(v) || out.0[..i].contains(&v)) {
                return None;
            }
            out.0[i] = v;
        }
        values.next().is_none().then_some(out)
    }
}

#[test]
fn reserved_and_conflicting_shortcuts_never_load() {
    let keys = Shortcuts::default();
    assert_eq!(Shortcuts::parse(&keys.encode()), Some(keys));
    for s in [
        "67,67,0,0,0,0,0,0,0,0,0,0",
        "0,1",
        "116,0,0,0,0,0,0,0,0,0,0,0",
        "65535,0,0,0,0,0,0,0,0,0,0,0",
    ] {
        assert!(Shortcuts::parse(s).is_none());
    }
}
