#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EdidInfo {
    pub name: Option<String>,
    pub width: Option<u32>,
    pub height: Option<u32>,
}

pub fn parse_edid(data: &[u8]) -> EdidInfo {
    if data.len() < 128 {
        return EdidInfo::default();
    }

    let mut info = EdidInfo::default();
    for at in (54..126).step_by(18) {
        if data[at] != 0 || data[at + 1] != 0 {
            if at == 54 {
                let width = u32::from(data[at + 2]) | (u32::from(data[at + 4] >> 4) << 8);
                let height = u32::from(data[at + 5]) | (u32::from(data[at + 7] >> 4) << 8);
                info.width = Some(width);
                info.height = Some(height);
            }
        } else if data[at + 3] == 0xfc {
            let raw: String = data[at + 5..at + 18]
                .iter()
                .map(|&b| if b < 0x80 { b as char } else { '?' })
                .collect();
            let trimmed = raw.split('\n').next().unwrap_or("").trim();
            if !trimmed.is_empty() {
                info.name = Some(trimmed.to_string());
            }
        }
    }

    info
}

pub fn edid_size(data: &[u8]) -> Option<(u32, u32)> {
    let info = parse_edid(data);
    match (info.width, info.height) {
        (Some(w), Some(h)) => Some((w, h)),
        _ => None,
    }
}

pub fn edid_name(data: &[u8]) -> Option<String> {
    parse_edid(data).name
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_edid_returns_empty_info() {
        let short = vec![0u8; 127];
        assert_eq!(parse_edid(&short), EdidInfo::default());
        assert_eq!(edid_size(&short), None);
        assert_eq!(edid_name(&short), None);
    }

    #[test]
    fn parses_preferred_mode_and_monitor_name() {
        let mut edid = vec![0u8; 128];
        // Preferred timing at 54: 2560x1440 (2560 = 0xA00, 1440 = 0x5A0).
        edid[54] = 0x10;
        edid[55] = 0x01;
        edid[56] = 0x00;
        edid[58] = 0xa0;
        edid[59] = 0xa0;
        edid[61] = 0x50;

        // Monitor name descriptor at 90: type 0xfc.
        edid[90] = 0;
        edid[91] = 0;
        edid[93] = 0xfc;
        let label = b"AOC 2790\n    ";
        edid[95..95 + label.len()].copy_from_slice(label);

        let info = parse_edid(&edid);
        assert_eq!(info.width, Some(2560));
        assert_eq!(info.height, Some(1440));
        assert_eq!(info.name.as_deref(), Some("AOC 2790"));
        assert_eq!(edid_size(&edid), Some((2560, 1440)));
        assert_eq!(edid_name(&edid).as_deref(), Some("AOC 2790"));
    }

    #[test]
    fn ignores_non_preferred_timing_blocks_for_size() {
        let mut edid = vec![0u8; 128];
        // Block 54 is a dummy descriptor (pixel clock 0), block 72 has timing.
        edid[72] = 0x01;
        edid[74] = 0x80;
        edid[76] = 0x70;
        edid[77] = 0x38;
        edid[79] = 0x40;

        assert_eq!(edid_size(&edid), None);
    }

    #[test]
    fn handles_non_ascii_and_blank_name_descriptors() {
        let mut edid = vec![0u8; 128];
        edid[72] = 0;
        edid[73] = 0;
        edid[75] = 0xfc;
        edid[77..90].copy_from_slice(b"   \n         ");
        assert_eq!(edid_name(&edid), None);

        edid[108] = 0;
        edid[109] = 0;
        edid[111] = 0xfc;
        let bytes = b"Mon\x80tor\n     ";
        edid[113..126].copy_from_slice(bytes);
        assert_eq!(edid_name(&edid).as_deref(), Some("Mon?tor"));
    }
}
