//! UI focus management, pointer hit-testing state, and resize edge detection.

use winit::window::{CursorIcon, ResizeDirection};

use crate::core::{PrimaryScreen, TextFieldId};

use super::geometry::{Point, Size};

/// Stable identifier for interactive widgets in the custom UI tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WidgetId {
    TitleToggleMode,
    TitleMinimize,
    TitleMaximize,
    TitleClose,
    NavItem(PrimaryScreen),
    PrimaryActionButton,
    FilterInput,
    ClearInputButton,
    CreateOfflineButton,
    MicrosoftSignInButton,
    AccountSelect(usize),
    AccountDelete(usize),
    CreateInstanceButton,
    BrowseImportButton,
    PreviewImportButton,
    ImportCopyButton,
    ImportReferenceButton,
    ImportModalCancelButton,
    ImportModalConfirmButton,
    ModalScrim,
    GoToSettingsButton,
    GoToAccountsButton,
    VersionFilterRelease,
    VersionFilterInstalled,
    ActivityFilterAll,
    ActivityFilterGame,
    ActivityFilterDownloads,
    ActivityFilterErrors,
    CheckOfflineButton,
    OptimizeWorldsButton,
    InstanceSelect(usize),
    InstanceToggleShared(usize),
    InstanceEditButton(usize),
    InstanceDuplicate(usize),
    InstanceOpenDir(usize),
    InstanceDelete(usize),
    InstanceStopButton(usize),
    InstanceEditNameInput,
    InstanceEditJvmArgsInput,
    InstanceEditMemAutoButton,
    InstanceEditMemDecButton,
    InstanceEditMemIncButton,
    InstanceEditJavaCycleButton,
    InstanceEditCancelButton,
    InstanceEditSaveButton,
    LoaderBuildCycleButton,
    InstallFabricButton,
    InstallForgeButton,
    InstallNeoForgeButton,
    InstallLocalModButton,
    SearchModrinthButton,
    SearchCurseForgeButton,
    ModToggle(usize),
    ModDelete(usize),
    RemoteModDownload(usize),
    RefreshManifestButton,
    CancelInstallButton,
    VersionAction(usize),
    ScanJavaButton,
    InstallJava8Button,
    InstallJava17Button,
    InstallJava21Button,
    OpenSetupWizardButton,
    SetupWizardToggleManifest,
    SetupWizardToggleJava(usize),
    SetupWizardSkipButton,
    SetupWizardStartButton,
    SaveCurseForgeKeyButton,
    CheckUpdatesButton,
    ApplyUpdateConfirmButton,
    DismissUpdateButton,
    MemoryDecreaseButton,
    MemoryIncreaseButton,
    ToggleRustAccelButton,
    ToggleZgcButton,
    ToggleMultiInstanceOptButton,
    ToggleBackgroundThrottleButton,
    ToggleMinimizeOnLaunchButton,
    OpenDataDirButton,
}

/// Interactive visual state for a widget.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct InteractionState {
    pub hovered: bool,
    pub pressed: bool,
    pub focused: bool,
}

/// Tracks hover, active press, and keyboard focus across frames.
#[derive(Debug, Default)]
pub struct InputState {
    pub cursor_pos: Option<Point>,
    pub hovered: Option<WidgetId>,
    pub pressed: Option<WidgetId>,
    pub focused: Option<WidgetId>,
    pub keyboard_focus_visible: bool,
    pub scroll_offset: f32,
}

impl InputState {
    pub fn interaction_for(&self, id: WidgetId) -> InteractionState {
        InteractionState {
            hovered: self.hovered == Some(id),
            pressed: self.pressed == Some(id),
            focused: self.focused == Some(id) && self.keyboard_focus_visible,
        }
    }

    pub fn is_text_input_focused(&self) -> bool {
        self.focused_text_field().is_some()
    }

    pub fn focused_text_field(&self) -> Option<TextFieldId> {
        match self.focused {
            Some(WidgetId::FilterInput) => Some(TextFieldId::ScreenPrimary),
            Some(WidgetId::InstanceEditNameInput) => Some(TextFieldId::InstanceEditorName),
            Some(WidgetId::InstanceEditJvmArgsInput) => Some(TextFieldId::InstanceEditorJvmArgs),
            _ => None,
        }
    }

    /// Moves keyboard focus forward or backward through the active focus order.
    pub fn cycle_focus(&mut self, order: &[WidgetId], backwards: bool) -> bool {
        if order.is_empty() {
            return false;
        }
        self.keyboard_focus_visible = true;
        let next = match self
            .focused
            .and_then(|id| order.iter().position(|&item| item == id))
        {
            Some(idx) => {
                if backwards {
                    if idx == 0 { order.len() - 1 } else { idx - 1 }
                } else {
                    (idx + 1) % order.len()
                }
            }
            None => {
                if backwards {
                    order.len() - 1
                } else {
                    0
                }
            }
        };
        let target = order[next];
        let changed = self.focused != Some(target);
        self.focused = Some(target);
        changed || self.keyboard_focus_visible
    }
}

/// Border edge detection for undecorated custom window resizing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResizeEdge {
    North,
    South,
    East,
    West,
    NorthEast,
    NorthWest,
    SouthEast,
    SouthWest,
}

impl ResizeEdge {
    pub const BORDER_THICKNESS: f32 = 6.0;

    /// Detects whether `pos` lies on the outer resize border of `window_size`.
    pub fn detect(pos: Point, window_size: Size) -> Option<Self> {
        let t = Self::BORDER_THICKNESS;
        let left = pos.x <= t;
        let right = pos.x >= (window_size.width - t).max(0.0);
        let top = pos.y <= t;
        let bottom = pos.y >= (window_size.height - t).max(0.0);

        match (left, right, top, bottom) {
            (true, _, true, _) => Some(Self::NorthWest),
            (_, true, true, _) => Some(Self::NorthEast),
            (true, _, _, true) => Some(Self::SouthWest),
            (_, true, _, true) => Some(Self::SouthEast),
            (true, _, _, _) => Some(Self::West),
            (_, true, _, _) => Some(Self::East),
            (_, _, true, _) => Some(Self::North),
            (_, _, _, true) => Some(Self::South),
            _ => None,
        }
    }

    pub const fn to_winit(self) -> ResizeDirection {
        match self {
            Self::North => ResizeDirection::North,
            Self::South => ResizeDirection::South,
            Self::East => ResizeDirection::East,
            Self::West => ResizeDirection::West,
            Self::NorthEast => ResizeDirection::NorthEast,
            Self::NorthWest => ResizeDirection::NorthWest,
            Self::SouthEast => ResizeDirection::SouthEast,
            Self::SouthWest => ResizeDirection::SouthWest,
        }
    }

    pub const fn cursor_icon(self) -> CursorIcon {
        match self {
            Self::North | Self::South => CursorIcon::NsResize,
            Self::East | Self::West => CursorIcon::EwResize,
            Self::NorthEast | Self::SouthWest => CursorIcon::NeswResize,
            Self::NorthWest | Self::SouthEast => CursorIcon::NwseResize,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tab_focus_cycles_forward_and_backward() {
        let mut input = InputState::default();
        let order = [
            WidgetId::TitleToggleMode,
            WidgetId::PrimaryActionButton,
            WidgetId::FilterInput,
        ];

        input.cycle_focus(&order, false);
        assert_eq!(input.focused, Some(WidgetId::TitleToggleMode));
        input.cycle_focus(&order, false);
        assert_eq!(input.focused, Some(WidgetId::PrimaryActionButton));
        input.cycle_focus(&order, true);
        assert_eq!(input.focused, Some(WidgetId::TitleToggleMode));
        input.cycle_focus(&order, true);
        assert_eq!(input.focused, Some(WidgetId::FilterInput));
    }

    #[test]
    fn resize_edge_detects_corners_and_edges() {
        let size = Size::new(800.0, 600.0);
        assert_eq!(
            ResizeEdge::detect(Point::new(2.0, 2.0), size),
            Some(ResizeEdge::NorthWest)
        );
        assert_eq!(
            ResizeEdge::detect(Point::new(798.0, 598.0), size),
            Some(ResizeEdge::SouthEast)
        );
        assert_eq!(
            ResizeEdge::detect(Point::new(400.0, 3.0), size),
            Some(ResizeEdge::North)
        );
        assert_eq!(ResizeEdge::detect(Point::new(400.0, 300.0), size), None);
    }
}
