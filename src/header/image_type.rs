use std::fmt::{Display, Formatter};

/// What an exposure was for, from the IMAGETYP card.
#[derive(Debug, Clone, Eq, PartialEq)]
pub enum ImageType {
    /// A frame of the sky itself.
    Light,
    /// A zero-length frame, to measure the sensor's readout offset.
    Bias,
    /// A frame taken with the shutter closed, to measure sensor noise.
    Dark,
    /// An evenly lit frame, to measure the optics' response across the field.
    Flat,
    /// A bias frame combined from many.
    MasterBias,
    /// A dark frame combined from many.
    MasterDark,
    /// A flat frame combined from many.
    MasterFlat,
    /// Anything else the card said.
    Unknown(String),
}

impl From<&String> for ImageType {
    fn from(value: &String) -> Self {
        Self::from(value.as_str())
    }
}

impl From<String> for ImageType {
    fn from(value: String) -> Self {
        Self::from(value.as_str())
    }
}

impl From<&str> for ImageType {
    /// **No two programs spell this card the same way.** An ASIAIR writes
    /// `'Light'`, N.I.N.A. `'LIGHT'`, PixInsight `'Master Flat'`, and others
    /// `'Light Frame'`, `'Flat Field'` or `'MASTER_DARK'`. Matching the exact
    /// lowercase word recognised the first two and left the rest `Unknown`,
    /// which reads downstream as an ordinary light — so a folder of master
    /// flats came back as seven one-frame targets of an unnamed object.
    ///
    /// So: fold case, drop everything that is not a letter or digit, and drop a
    /// trailing `frame` or `field`. `'Master Flat'`, `'MASTER-FLAT'` and
    /// `'masterFlatFrame'` are then one thing, as they were always meant to be.
    ///
    /// **`'Dark Flat'` is deliberately left unknown.** A flat-dark is neither a
    /// dark nor a flat, and guessing either way would subtract the wrong frame
    /// from the wrong thing — an error that looks like a gradient rather than
    /// like a mistake.
    fn from(value: &str) -> Self {
        let folded: String = value
            .chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .flat_map(char::to_lowercase)
            .collect();
        let folded = folded
            .strip_suffix("frame")
            .or_else(|| folded.strip_suffix("field"))
            .unwrap_or(&folded);

        match folded {
            "light" => Self::Light,
            "bias" => Self::Bias,
            "dark" => Self::Dark,
            "flat" => Self::Flat,
            "masterbias" => Self::MasterBias,
            "masterdark" => Self::MasterDark,
            "masterflat" => Self::MasterFlat,
            _ => Self::Unknown(value.to_string()),
        }
    }
}

impl Display for ImageType {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        match self {
            ImageType::Light => write!(f, "Light"),
            ImageType::Bias => write!(f, "Bias"),
            ImageType::Dark => write!(f, "Dark"),
            ImageType::Flat => write!(f, "Flat"),
            ImageType::MasterBias => write!(f, "MasterBias"),
            ImageType::MasterDark => write!(f, "MasterDark"),
            ImageType::MasterFlat => write!(f, "MasterFlat"),
            ImageType::Unknown(v) => write!(f, "{}", v),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::ImageType;

    #[test]
    fn the_spellings_the_capture_programs_actually_write() {
        for (written, expected) in [
            ("Light", ImageType::Light),
            ("LIGHT", ImageType::Light),
            ("Light Frame", ImageType::Light),
            ("Flat Field", ImageType::Flat),
            ("Master Flat", ImageType::MasterFlat),
            ("MASTER_DARK", ImageType::MasterDark),
            ("masterBiasFrame", ImageType::MasterBias),
        ] {
            assert_eq!(ImageType::from(written), expected, "from {written:?}");
        }
    }

    #[test]
    fn a_flat_dark_is_neither_and_says_so() {
        // Guessing either way subtracts the wrong frame from the wrong thing.
        assert_eq!(
            ImageType::from("Dark Flat"),
            ImageType::Unknown("Dark Flat".into())
        );
    }

    #[test]
    fn what_display_writes_reads_back_as_itself() {
        for kind in [
            ImageType::Light,
            ImageType::Bias,
            ImageType::Dark,
            ImageType::Flat,
            ImageType::MasterBias,
            ImageType::MasterDark,
            ImageType::MasterFlat,
        ] {
            assert_eq!(ImageType::from(kind.to_string().as_str()), kind);
        }
    }
}
