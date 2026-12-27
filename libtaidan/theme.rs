use crate::cfg::Desktop;

macro_rules! generate_accent {
    ($($color:ident => $hex:literal),*$(,)?) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
        #[serde(rename_all = "lowercase")]
        pub enum Accent { $($color,)* }

        impl Accent {
            pub const ALL: [Self; 9] = [$(Self::$color,)*];

            #[must_use]
            pub const fn id(self) -> &'static str { ::preinterpret::preinterpret! {
                match self { $(Self::$color => [!lower! $color],)* }
            } }

            #[must_use]
            pub fn from_id(id: &str) -> Option<Self> { ::preinterpret::preinterpret! {
                match id {
                    $([!lower! $color] => Some(Self::$color),)*
                    _ => None,
                }
            } }

            #[must_use]
            pub const fn hex(self) -> &'static str {
                match self { $(Self::$color => $hex,)* }
            }
        }
    };
}

generate_accent![
    Blue => "#3584e4",
    Teal => "#2190a4",
    Green => "#3a944a",
    Yellow => "#c88800",
    Orange => "#ed5b00",
    Red => "#e62d42",
    Pink => "#d56199",
    Purple => "#9141ac",
    Slate => "#6f8396",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GrubTheme {
    Light,
    Dark,
    Darker,
}

impl GrubTheme {
    #[must_use]
    pub const fn new(dark: bool, breeze_dark: bool) -> Self {
        match (dark, breeze_dark) {
            (false, _) => Self::Light,
            (true, true) => Self::Dark,
            (true, false) => Self::Darker,
        }
    }

    #[must_use]
    pub const fn package(self) -> &'static str {
        match self {
            Self::Light => "ultramarine-grub-theme-light",
            Self::Dark => "ultramarine-grub-theme-dark",
            Self::Darker => "ultramarine-grub-theme-darker",
        }
    }
}

// TODO: v2: this should be decided by the distribution in `taidan.toml`.
// In general, the distribution should provide different versions of `taidan.toml` for
// different editions / variants.
impl Desktop {
    #[must_use]
    pub fn supports_accent(self) -> bool {
        matches!(self, Self::Plasma | Self::Gnome)
    }

    #[must_use]
    pub const fn themes(self, dark: bool) -> Option<Themes> {
        Some(match self {
            Self::Gnome => {
                Themes { gtk: if dark { "Adwaita-dark" } else { "Adwaita" }, icons: None, wm: None }
            }
            // budgie and xfce panels stay dark in either mode, so light mode keeps the icon themes
            // with light panel icons
            Self::Budgie => Themes {
                gtk: if dark { "Fluent-round-Dark" } else { "Fluent-round-Light" },
                icons: Some(if dark { "Fluent-dark" } else { "Fluent" }),
                wm: None,
            },
            Self::Xfce => Themes {
                gtk: if dark { "Orchis-Dark" } else { "Orchis-Light" },
                icons: Some(if dark { "Papirus-Dark" } else { "Papirus" }),
                wm: Some(if dark { "Orchis-Dark" } else { "Orchis-Light" }),
            },
            Self::Plasma | Self::Other => return None,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Themes {
    pub gtk: &'static str,
    pub icons: Option<&'static str>,
    pub wm: Option<&'static str>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accent_ids_round_trip() {
        for accent in Accent::ALL {
            assert_eq!(Accent::from_id(accent.id()), Some(accent));
            let json = serde_json::to_value(accent).unwrap();
            assert_eq!(json, accent.id());
        }
        assert_eq!(Accent::from_id("bogus"), None);
    }

    #[test]
    fn accent_only_where_it_works() {
        assert!(Desktop::Gnome.supports_accent());
        assert!(Desktop::from_gui_env("gnome").supports_accent());
        assert!(Desktop::Plasma.supports_accent());
        assert!(!Desktop::from_gui_env("unknown").supports_accent());
        assert!(!Desktop::Budgie.supports_accent());
        assert!(!Desktop::Xfce.supports_accent());
        assert!(!Desktop::from_gui_env("").supports_accent());
    }

    #[test]
    fn grub_theme_follows_the_dark_style() {
        assert_eq!(GrubTheme::new(false, true), GrubTheme::Light);
        assert_eq!(GrubTheme::new(true, false), GrubTheme::Darker);
        assert_eq!(GrubTheme::new(true, true), GrubTheme::Dark);
        assert_eq!(GrubTheme::Darker.package(), "ultramarine-grub-theme-darker");
    }

    #[test]
    fn themes_per_gui_env() {
        let themes = |gui_env, dark| Desktop::from_gui_env(gui_env).themes(dark);
        let budgie = themes("budgie", true).unwrap();
        assert_eq!((budgie.gtk, budgie.icons), ("Fluent-round-Dark", Some("Fluent-dark")));
        let budgie = themes("budgie", false).unwrap();
        assert_eq!((budgie.gtk, budgie.icons), ("Fluent-round-Light", Some("Fluent")));
        let xfce = themes("xfce", false).unwrap();
        assert_eq!(
            (xfce.gtk, xfce.icons, xfce.wm),
            ("Orchis-Light", Some("Papirus"), Some("Orchis-Light"))
        );
        let gnome = themes("gnome", true).unwrap();
        assert_eq!((gnome.gtk, gnome.icons), ("Adwaita-dark", None));
        assert_eq!(themes("plasma", true), None);
        assert_eq!(Desktop::Plasma.themes(true), None);
    }
}
