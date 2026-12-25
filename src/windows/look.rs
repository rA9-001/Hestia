//! What the user can change about the looks, and how it is remembered.

use core::mem::size_of;
use core::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::{COLORREF, HWND, WIN32_ERROR};
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, REG_DWORD, REG_ROUTINE_FLAGS, RRF_RT_REG_DWORD,
};
use windows_sys::Win32::UI::Controls::Dialogs::{
    CC_ANYCOLOR, CC_FULLOPEN, CC_RGBINIT, CHOOSECOLORW,
};
use windows_sys::core::{BOOL, PCWSTR};
use windows_sys::{s, w};

use super::library::Library;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Theme {
    /// Bars on a solid background, the default.
    Ember,
    /// The same on a lighter, see-through background with a bright edge.
    Glass,
    /// Large outlined numbers without a window around them.
    Floating,
    /// The last minute as curves instead of bars.
    History,
    /// The blocky digits and bars of an arcade game.
    Pixel,
    /// A digital display with seven segments per digit.
    Digital,
    /// Frame and dotted curves, like the monitors that run in a terminal.
    Terminal,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Look {
    pub theme: Theme,
    pub accent: COLORREF,
    pub background: COLORREF,
    /// Of the background, in percent. Text and bars always stay solid.
    pub opacity: u32,
    /// In percent, on top of the scaling of the display.
    pub size: u32,
}

pub const THEMES: [(PCWSTR, Theme); 7] = [
    (w!("Ember"), Theme::Ember),
    (w!("Glass"), Theme::Glass),
    (w!("Floating"), Theme::Floating),
    (w!("History"), Theme::History),
    (w!("Pixel"), Theme::Pixel),
    (w!("Digital"), Theme::Digital),
    (w!("Terminal"), Theme::Terminal),
];
pub const ACCENTS: [(PCWSTR, COLORREF); 6] = [
    (w!("Ember"), rgb(242, 125, 48)),
    (w!("Blue"), rgb(74, 168, 255)),
    (w!("Green"), rgb(76, 203, 122)),
    (w!("Violet"), rgb(165, 139, 255)),
    (w!("Pink"), rgb(255, 111, 159)),
    (w!("White"), rgb(240, 234, 228)),
];
pub const BACKGROUNDS: [(PCWSTR, COLORREF); 4] = [
    (w!("Charcoal"), rgb(24, 21, 19)),
    (w!("Black"), rgb(0, 0, 0)),
    (w!("Night blue"), rgb(19, 26, 38)),
    (w!("Light"), rgb(245, 241, 236)),
];
pub const OPACITIES: [(PCWSTR, u32); 6] = [
    (w!("100 %"), 100),
    (w!("80 %"), 80),
    (w!("60 %"), 60),
    (w!("40 %"), 40),
    (w!("20 %"), 20),
    (w!("None"), 0),
];
pub const SIZES: [(PCWSTR, u32); 6] = [
    (w!("80 %"), 80),
    (w!("90 %"), 90),
    (w!("100 %"), 100),
    (w!("110 %"), 110),
    (w!("120 %"), 120),
    (w!("150 %"), 150),
];

const KEY: PCWSTR = w!(r"Software\Hestia");
/// In the order of [`Look::to_numbers`].
const NAMES: [PCWSTR; 5] = [
    w!("Theme"),
    w!("Accent"),
    w!("Background"),
    w!("Opacity"),
    w!("Size"),
];

pub const fn rgb(r: u8, g: u8, b: u8) -> COLORREF {
    r as u32 | (g as u32) << 8 | (b as u32) << 16
}

impl Look {
    pub const DEFAULT: Self = Self {
        theme: Theme::Ember,
        accent: ACCENTS[0].1,
        background: BACKGROUNDS[0].1,
        opacity: 100,
        size: 100,
    };

    /// A theme brings the opacity that suits it, which can be changed afterwards.
    pub fn with_theme(self, theme: Theme) -> Self {
        let opacity = match theme {
            Theme::Glass => 40,
            Theme::Floating => 0,
            _ => 100,
        };
        Self {
            theme,
            opacity,
            ..self
        }
    }

    fn to_numbers(self) -> [u32; 5] {
        let theme = self.theme as u32;
        [theme, self.accent, self.background, self.opacity, self.size]
    }

    /// Whatever is missing or makes no sense becomes the default.
    fn from_numbers(numbers: [Option<u32>; 5]) -> Self {
        let [theme, accent, background, opacity, size] = numbers;
        let default = Self::DEFAULT;
        let color = |number: Option<u32>| number.filter(|&color| color <= 0xff_ffff);
        Self {
            theme: theme
                .and_then(|index| THEMES.get(index as usize))
                .map_or(default.theme, |&(_, theme)| theme),
            accent: color(accent).unwrap_or(default.accent),
            background: color(background).unwrap_or(default.background),
            opacity: opacity.filter(|&o| o <= 100).unwrap_or(default.opacity),
            size: size
                .filter(|size| (50..=400).contains(size))
                .unwrap_or(default.size),
        }
    }

    pub fn load() -> Self {
        type GetValue = unsafe extern "system" fn(
            HKEY,
            PCWSTR,
            PCWSTR,
            REG_ROUTINE_FLAGS,
            *mut u32,
            *mut u32,
            *mut u32,
        ) -> WIN32_ERROR;
        let registry = Library::load(w!("advapi32.dll"));
        let function = unsafe { registry.function::<GetValue>(s!("RegGetValueW")) };
        let Some(get_value) = function else {
            return Self::DEFAULT;
        };
        Self::from_numbers(NAMES.map(|name| {
            let (mut number, mut size) = (0, size_of::<u32>() as u32);
            let (user, flags) = (HKEY_CURRENT_USER, RRF_RT_REG_DWORD);
            let error =
                unsafe { get_value(user, KEY, name, flags, null_mut(), &mut number, &mut size) };
            (error == 0).then_some(number)
        }))
    }

    pub fn save(self) {
        type SetValue =
            unsafe extern "system" fn(HKEY, PCWSTR, PCWSTR, u32, *const u32, u32) -> WIN32_ERROR;
        let registry = Library::load(w!("advapi32.dll"));
        let function = unsafe { registry.function::<SetValue>(s!("RegSetKeyValueW")) };
        let Some(set_value) = function else {
            return;
        };
        for (name, number) in NAMES.into_iter().zip(self.to_numbers()) {
            let size = size_of::<u32>() as u32;
            unsafe { set_value(HKEY_CURRENT_USER, KEY, name, REG_DWORD, &number, size) };
        }
    }
}

/// Lets the user pick any colour in the dialog that Windows has for it.
pub fn pick_color(window: HWND, current: COLORREF) -> Option<COLORREF> {
    type ChooseColor = unsafe extern "system" fn(*mut CHOOSECOLORW) -> BOOL;
    let dialogs = Library::load(w!("comdlg32.dll"));
    let mut custom = [rgb(255, 255, 255); 16];
    custom[0] = current;
    let mut choice = CHOOSECOLORW {
        lStructSize: size_of::<CHOOSECOLORW>() as u32,
        hwndOwner: window,
        hInstance: null_mut(),
        rgbResult: current,
        lpCustColors: custom.as_mut_ptr(),
        Flags: CC_RGBINIT | CC_FULLOPEN | CC_ANYCOLOR,
        lCustData: 0,
        lpfnHook: None,
        lpTemplateName: null(),
    };
    unsafe {
        let choose_color: ChooseColor = dialogs.function(s!("ChooseColorW"))?;
        (choose_color(&mut choice) != 0).then_some(choice.rgbResult)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_look_survives_being_saved() {
        let look = Look {
            theme: Theme::History,
            accent: rgb(1, 2, 3),
            background: rgb(250, 251, 252),
            opacity: 0,
            size: 150,
        };
        assert_eq!(Look::from_numbers(look.to_numbers().map(Some)), look);
    }

    #[test]
    fn nonsense_becomes_the_default() {
        assert_eq!(Look::from_numbers([None; 5]), Look::DEFAULT);
        assert_eq!(Look::from_numbers([Some(u32::MAX); 5]), Look::DEFAULT);
        assert_eq!(Look::from_numbers([Some(0); 5]).size, 100);
    }

    #[test]
    fn themes_are_numbered_like_their_table() {
        for (index, (_, theme)) in THEMES.into_iter().enumerate() {
            assert_eq!(theme as usize, index);
        }
    }
}
