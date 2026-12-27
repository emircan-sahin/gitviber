//! What the top bar has room to spell out. The window's width in interface-scale units decides:
//! words go one after another as it narrows (or the interface grows), icons and tooltips stay.

use gpui_kit::{App, Pixels, Window, px};

use crate::Settings;

/// Which of the top bar's words are drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BarWords {
    /// "GitViber" beside the logo, the first to go.
    pub wordmark: bool,
    /// "Not published" beside the branch.
    pub unpublished: bool,
    /// "Worktrees" on the chip of the main folder.
    pub worktrees: bool,
    /// "Pull", "Push", "Publish", a running action's name and the update badge's text.
    pub verbs: bool,
    /// The narrowest: the buttons stand closer together, and the logo, the chips' chevrons and
    /// the branch's slash go.
    pub tight: bool,
}

impl BarWords {
    /// In a window `width` wide at interface scale `scale`.
    pub fn at(width: Pixels, scale: f32) -> Self {
        let w = f32::from(width) / scale.max(0.5);
        Self {
            wordmark: w >= 1300.,
            unpublished: w >= 1240.,
            worktrees: w >= 1180.,
            verbs: w >= 1100.,
            tight: w < 780.,
        }
    }

    pub fn of(window: &Window, cx: &App) -> Self {
        Self::at(window.viewport_size().width, Settings::get(cx).ui_scale)
    }

    /// The gap between the bar's buttons.
    pub fn gap(self) -> Pixels {
        if self.tight { px(0.) } else { px(4.) }
    }

    /// The room on either side of a divider between groups of buttons.
    pub fn divider_margin(self) -> Pixels {
        if self.tight { px(1.) } else { px(4.) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_go_in_order_as_the_room_does() {
        let words = |w: f32, s: f32| {
            let b = BarWords::at(px(w), s);
            [b.wordmark, b.unpublished, b.worktrees, b.verbs]
        };
        assert_eq!(words(1480., 1.), [true; 4]);
        // Each step down drops the next word only, the order of the list.
        let mut before = [true; 4];
        for w in (400..1600).rev().step_by(10) {
            let now = words(w as f32, 1.);
            for i in 0..4 {
                assert!(before[i] || !now[i], "{w}: word {i} came back");
                if i > 0 {
                    assert!(!now[i - 1] || now[i], "{w}: word {i} went before {}", i - 1);
                }
            }
            before = now;
        }
        // The interface scale narrows it as the window does.
        assert_eq!(words(1400., 1.5), words(933., 1.));
    }
}
