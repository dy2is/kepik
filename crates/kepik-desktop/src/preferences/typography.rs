use super::*;
use std::sync::{Arc, OnceLock};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Typeface {
    GoogleSans,
    DmSans,
    System,
    Serif,
}

type FontPair = [Arc<FontData>; 2];

impl Typeface {
    pub(super) fn name(self) -> &'static str {
        match self {
            Self::GoogleSans => "Google Sans",
            Self::DmSans => "DM Sans",
            Self::System if cfg!(windows) => "Segoe UI",
            Self::System => "DejaVu Sans",
            Self::Serif if cfg!(windows) => "Georgia",
            Self::Serif => "DejaVu Serif",
        }
    }

    fn pair(self) -> Option<&'static FontPair> {
        static SYSTEM: OnceLock<Option<FontPair>> = OnceLock::new();
        static SERIF: OnceLock<Option<FontPair>> = OnceLock::new();
        static DM: OnceLock<Option<FontPair>> = OnceLock::new();
        let cache = match self {
            Self::GoogleSans => return None,
            Self::DmSans => &DM,
            Self::System => &SYSTEM,
            Self::Serif => &SERIF,
        };
        cache
            .get_or_init(|| {
                let (regular, bold) = match self {
                    Self::System if cfg!(windows) => ("segoeui.ttf", "segoeuib.ttf"),
                    Self::System => ("DejaVuSans.ttf", "DejaVuSans-Bold.ttf"),
                    Self::Serif if cfg!(windows) => ("georgia.ttf", "georgiab.ttf"),
                    Self::Serif => ("DejaVuSerif.ttf", "DejaVuSerif-Bold.ttf"),
                    Self::DmSans => {
                        return Some([
                            Arc::new(FontData::from_static(include_bytes!(
                                "../../assets/DM-Sans-Regular.ttf"
                            ))),
                            Arc::new(FontData::from_static(include_bytes!(
                                "../../assets/DM-Sans-Bold.ttf"
                            ))),
                        ])
                    }
                    Self::GoogleSans => return None,
                };
                let dir = if cfg!(windows) {
                    PathBuf::from(std::env::var_os("SystemRoot")?).join("Fonts")
                } else {
                    PathBuf::from("/usr/share/fonts/truetype/dejavu")
                };
                let read = |file: &str| {
                    let bytes = std::fs::read(dir.join(file)).ok()?;
                    rustybuzz::Face::from_slice(&bytes, 0)?;
                    Some(Arc::new(FontData::from_owned(bytes)))
                };
                Some([read(regular)?, read(bold)?])
            })
            .as_ref()
    }

    pub(super) fn available(self) -> bool {
        self == Self::GoogleSans || self.pair().is_some()
    }

    pub(super) fn install(self, ctx: &Context) {
        let id = Id::new("desktop_typeface");
        if ctx.data(|d| d.get_temp::<Typeface>(id)) == Some(self) {
            return;
        }
        let mut defs = design::font_definitions();
        if let Some([regular, bold]) = self.pair() {
            for (family, face, name) in [
                (FontFamily::Proportional, regular, "Desktop"),
                (design::bold(16.).family, bold, "Desktop Bold"),
                (design::medium(16.).family, bold, "Desktop Bold"),
                (FontFamily::Name("Display".into()), bold, "Desktop Bold"),
            ] {
                defs.font_data.insert(name.into(), face.clone());
                let order = defs.families.get_mut(&family).expect("desktop family");
                order.insert(0, name.into());
            }
        }
        ctx.set_fonts(defs);
        ctx.data_mut(|d| d.insert_temp(id, self));
    }
}
