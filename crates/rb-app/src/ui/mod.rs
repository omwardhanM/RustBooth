pub mod theme;
pub mod titlebar;
pub mod widgets;

/// Top-level traditional navigation tabs positioned below the header card.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Tab {
    #[default]
    Background,
    Color,
    Camera,
    Settings,
    About,
}

impl Tab {
    pub const ALL: &'static [(Tab, &'static str)] = &[
        (Self::Background, "Background"),
        (Self::Color, "Color"),
        (Self::Camera, "Camera"),
        (Self::Settings, "Settings"),
        (Self::About, "About"),
    ];
}
