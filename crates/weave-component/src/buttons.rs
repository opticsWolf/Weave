// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! What a button looks like: its icon and the meaning of its colour.
//!
//! Every `action` control takes its look from here. A button labelled
//! "Save" gets the disk in the theme's green without saying so; one with a
//! label of its own names an `icon` and a `tone` in its declaration. A tone is
//! a meaning, not a colour: the front end draws it in the colour its theme
//! gives that meaning.
//!
//! The two galleries (`weave-stdlib`'s `ButtonGallery` and
//! `IconButtonGallery`) show these lists, so a button added here is in them.

/// What a button's icon colour says.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tone {
    /// The colour of the button's text.
    #[default]
    Neutral,
    /// It creates, commits or says yes: the theme's green.
    Success,
    /// It asks for attention: the theme's yellow.
    Warning,
    /// It destroys, stops or says no: the theme's red.
    Danger,
    /// It informs or keeps in step: the theme's blue.
    Info,
    /// The theme's accent.
    Accent,
}

impl Tone {
    /// Every tone, by the name a declaration uses.
    pub const ALL: [(&'static str, Tone); 6] = [
        ("neutral", Tone::Neutral),
        ("success", Tone::Success),
        ("warning", Tone::Warning),
        ("danger", Tone::Danger),
        ("info", Tone::Info),
        ("accent", Tone::Accent),
    ];

    /// The tone called *name*.
    pub fn parse(name: &str) -> Option<Tone> {
        Tone::ALL.iter().find(|(n, _)| *n == name).map(|(_, t)| *t)
    }

    /// Its name in a declaration.
    pub fn name(self) -> &'static str {
        Tone::ALL.iter().find(|(_, t)| *t == self).map_or("neutral", |(n, _)| n)
    }
}

/// One known button.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Look {
    pub label: &'static str,
    /// Its icon's file name in `weave/resources/widget_icons`, without `.svg`.
    pub icon: &'static str,
    pub tone: Tone,
}

/// Buttons that belong together.
#[derive(Clone, Copy, Debug)]
pub struct Category {
    pub name: &'static str,
    pub buttons: &'static [Look],
}

const fn look(label: &'static str, icon: &'static str, tone: Tone) -> Look {
    Look { label, icon, tone }
}

fn find(list: &'static [Category], label: &str) -> Option<&'static Look> {
    list.iter().flat_map(|c| c.buttons).find(|b| b.label == label)
}

/// The look of a button labelled *label*. The two lists draw a few labels
/// differently, so one that shows its *icon_only* looks in [`ICON_BUTTONS`]
/// first and one with a text in [`BUTTONS`].
pub fn of_label(label: &str, icon_only: bool) -> Option<&'static Look> {
    let (first, second) = if icon_only { (ICON_BUTTONS, BUTTONS) } else { (BUTTONS, ICON_BUTTONS) };
    find(first, label).or_else(|| find(second, label))
}

/// Buttons with a text.
pub const BUTTONS: &[Category] = &[
    Category {
        name: "Action & Execution",
        buttons: &[
            look("Start", "player-play", Tone::Neutral),
            look("Stop", "player-stop", Tone::Danger),
            look("Play", "player-play", Tone::Neutral),
            look("Pause", "player-pause", Tone::Neutral),
            look("Resume", "player-play", Tone::Success),
            look("Run", "terminal", Tone::Neutral),
            look("Execute", "bolt", Tone::Neutral),
            look("Apply", "circle-check", Tone::Success),
            look("Commit", "git-commit", Tone::Neutral),
            look("Submit", "send", Tone::Success),
            look("Send", "send", Tone::Neutral),
            look("Retry", "refresh-alert", Tone::Warning),
            look("Abort", "ban", Tone::Danger),
        ],
    },
    Category {
        name: "Decisions & Dialogs",
        buttons: &[
            look("OK", "check", Tone::Success),
            look("Cancel", "cancel", Tone::Danger),
            look("Yes", "check", Tone::Success),
            look("No", "cancel", Tone::Danger),
            look("Confirm", "check", Tone::Success),
            look("Deny", "cancel", Tone::Danger),
            look("Agree", "check", Tone::Success),
            look("Decline", "cancel", Tone::Danger),
            look("Approve", "circle-check", Tone::Success),
            look("Reject", "circle-x", Tone::Danger),
            look("Ignore", "check", Tone::Neutral),
            look("Dismiss", "cancel", Tone::Neutral),
        ],
    },
    Category {
        name: "Navigation & Flow",
        buttons: &[
            look("Next", "player-skip-forward", Tone::Neutral),
            look("Back", "player-skip-back", Tone::Neutral),
            look("Previous", "player-skip-back", Tone::Neutral),
            look("Continue", "player-play", Tone::Neutral),
            look("Skip", "player-skip-forward", Tone::Neutral),
            look("Home", "home", Tone::Neutral),
            look("Menu", "menu-2", Tone::Neutral),
            look("Finish", "list-check", Tone::Success),
            look("Done", "check", Tone::Success),
            look("View", "eye", Tone::Neutral),
            look("Details", "info-circle", Tone::Neutral),
        ],
    },
    Category {
        name: "File & System Ops",
        buttons: &[
            look("New", "file-plus", Tone::Success),
            look("Save", "device-floppy", Tone::Success),
            look("Save As", "device-floppy", Tone::Neutral),
            look("Discard", "trash", Tone::Danger),
            look("Open", "folder-open", Tone::Neutral),
            look("Close", "cancel", Tone::Neutral),
            look("Load", "download", Tone::Neutral),
            look("Eject", "player-eject", Tone::Neutral),
            look("Reload", "reload", Tone::Neutral),
            look("Import", "file-import", Tone::Neutral),
            look("Export", "file-export", Tone::Neutral),
            look("Print", "printer", Tone::Neutral),
            look("Delete", "trash", Tone::Danger),
            look("Restore", "restore", Tone::Neutral),
        ],
    },
    Category {
        name: "Account & Access",
        buttons: &[
            look("Login", "login", Tone::Neutral),
            look("Logout", "logout", Tone::Neutral),
            look("Sign Up", "user-plus", Tone::Neutral),
            look("Register", "forms", Tone::Neutral),
            look("Join", "users-plus", Tone::Neutral),
            look("Leave", "users-minus", Tone::Neutral),
            look("Reset", "rotate", Tone::Danger),
            look("Recover", "history", Tone::Neutral),
        ],
    },
    Category {
        name: "Editing",
        buttons: &[
            look("Undo", "arrow-back-up", Tone::Neutral),
            look("Redo", "arrow-forward-up", Tone::Neutral),
            look("Cut", "cut", Tone::Neutral),
            look("Copy", "copy", Tone::Neutral),
            look("Paste", "clipboard", Tone::Neutral),
            look("Edit", "pencil", Tone::Neutral),
            look("Rename", "cursor-text", Tone::Neutral),
            look("Duplicate", "copy-plus", Tone::Neutral),
            look("Add", "plus", Tone::Success),
            look("Insert", "square-plus", Tone::Success),
            look("Remove", "square-minus", Tone::Danger),
            look("Clear", "eraser", Tone::Neutral),
        ],
    },
    Category {
        name: "Selection & Search",
        buttons: &[
            look("Select All", "select-all", Tone::Neutral),
            look("Deselect", "deselect", Tone::Neutral),
            look("Invert", "flip-horizontal", Tone::Neutral),
            look("Filter", "filter", Tone::Neutral),
            look("Sort", "arrows-sort", Tone::Neutral),
            look("Search", "search", Tone::Neutral),
            look("Find", "search", Tone::Neutral),
            look("Replace", "replace", Tone::Neutral),
        ],
    },
    Category {
        name: "Graph & Canvas",
        buttons: &[
            look("Connect", "plug", Tone::Success),
            look("Disconnect", "plug-off", Tone::Danger),
            look("Evaluate", "bolt", Tone::Neutral),
            look("Refresh", "refresh", Tone::Neutral),
            look("Rescan", "refresh", Tone::Neutral),
            look("Fit", "arrows-maximize", Tone::Neutral),
            look("Snap", "magnet", Tone::Neutral),
            look("Group", "folder-plus", Tone::Neutral),
            look("Ungroup", "folders", Tone::Neutral),
        ],
    },
    Category {
        name: "Data & Transfer",
        buttons: &[
            look("Upload", "cloud-upload", Tone::Neutral),
            look("Download", "cloud-download", Tone::Neutral),
            look("Sync", "refresh-dot", Tone::Info),
            look("Fetch", "transfer-in", Tone::Neutral),
            look("Push", "transfer-out", Tone::Neutral),
            look("Pull", "git-pull-request", Tone::Neutral),
            look("Merge", "git-merge", Tone::Neutral),
            look("Compare", "git-compare", Tone::Neutral),
            look("Validate", "checklist", Tone::Success),
            look("Preview", "zoom-scan", Tone::Neutral),
        ],
    },
    Category {
        name: "Status & Diagnostics",
        buttons: &[
            look("Report", "report-analytics", Tone::Neutral),
            look("Diagnose", "stethoscope", Tone::Neutral),
            look("Inspect", "microscope", Tone::Neutral),
            look("Debug", "bug", Tone::Warning),
            look("Log", "list-details", Tone::Neutral),
            look("Monitor", "activity", Tone::Neutral),
        ],
    },
    Category {
        name: "Sharing & Publishing",
        buttons: &[
            look("Share", "share-2", Tone::Neutral),
            look("Publish", "world-upload", Tone::Success),
            look("Unpublish", "world-off", Tone::Danger),
            look("Copy Link", "link", Tone::Neutral),
            look("Invite", "user-share", Tone::Neutral),
            look("Email", "mail-forward", Tone::Neutral),
        ],
    },
    Category {
        name: "Organisation",
        buttons: &[
            look("Tag", "tag", Tone::Neutral),
            look("Bookmark", "bookmark", Tone::Neutral),
            look("Pin", "pin", Tone::Neutral),
            look("Flag", "flag", Tone::Warning),
            look("Archive", "archive", Tone::Neutral),
            look("Unarchive", "archive-off", Tone::Neutral),
        ],
    },
    Category {
        name: "Settings & Help",
        buttons: &[
            look("Settings", "settings", Tone::Neutral),
            look("Preferences", "adjustments-horizontal", Tone::Neutral),
            look("Theme", "palette", Tone::Neutral),
            look("Shortcuts", "keyboard", Tone::Neutral),
            look("About", "info-circle", Tone::Neutral),
            look("Help", "help-circle", Tone::Neutral),
            look("Docs", "book", Tone::Neutral),
            look("Tutorial", "school", Tone::Neutral),
            look("Feedback", "message-report", Tone::Neutral),
            look("Report Bug", "bug", Tone::Neutral),
        ],
    },
];

/// Buttons that show their icon alone, in a tool row.
pub const ICON_BUTTONS: &[Category] = &[
    Category {
        name: "File & System Ops",
        buttons: &[
            look("New", "file-plus", Tone::Success),
            look("Open", "folder-open", Tone::Neutral),
            look("Save", "device-floppy", Tone::Success),
            look("Save As", "device-floppy", Tone::Neutral),
            look("Close", "cancel", Tone::Neutral),
            look("Print", "printer", Tone::Neutral),
            look("Export", "file-export", Tone::Neutral),
            look("Import", "file-import", Tone::Neutral),
            look("Exit", "door-exit", Tone::Danger),
        ],
    },
    Category {
        name: "Advanced File Ops",
        buttons: &[
            look("Markdown", "markdown", Tone::Neutral),
            look("PDF", "file-type-pdf", Tone::Neutral),
            look("Archive", "archive", Tone::Neutral),
            look("Compress", "file-type-zip", Tone::Neutral),
            look("Permissions", "lock-access", Tone::Neutral),
            look("Read Only", "lock", Tone::Neutral),
        ],
    },
    Category {
        name: "Edit & Clipboard",
        buttons: &[
            look("Undo", "arrow-back-up", Tone::Neutral),
            look("Redo", "arrow-forward-up", Tone::Neutral),
            look("Cut", "cut", Tone::Neutral),
            look("Copy", "copy", Tone::Neutral),
            look("Paste", "clipboard", Tone::Neutral),
            look("Edit", "pencil", Tone::Neutral),
            look("Duplicate", "copy-plus", Tone::Neutral),
            look("Find", "search", Tone::Neutral),
            look("Search", "search", Tone::Neutral),
            look("Replace", "replace", Tone::Neutral),
            look("Clear", "eraser", Tone::Neutral),
            look("History", "history", Tone::Neutral),
        ],
    },
    Category {
        name: "Text & Formatting",
        buttons: &[
            look("Bold", "bold", Tone::Neutral),
            look("Italic", "italic", Tone::Neutral),
            look("Underline", "underline", Tone::Neutral),
            look("Strike", "strikethrough", Tone::Neutral),
            look("Align Left", "align-left", Tone::Neutral),
            look("Align Center", "align-center", Tone::Neutral),
            look("Align Right", "align-right", Tone::Neutral),
            look("Justify", "align-justified", Tone::Neutral),
            look("List", "list", Tone::Neutral),
            look("Code", "code", Tone::Neutral),
            look("Link", "link", Tone::Neutral),
            look("Attach", "paperclip", Tone::Neutral),
        ],
    },
    Category {
        name: "View & Layout",
        buttons: &[
            look("Zoom In", "zoom-in", Tone::Neutral),
            look("Zoom Out", "zoom-out", Tone::Neutral),
            look("Fit", "arrows-maximize", Tone::Neutral),
            look("Fullscreen", "maximize", Tone::Neutral),
            look("Refresh", "refresh", Tone::Neutral),
            look("Rescan", "refresh", Tone::Neutral),
            look("Reload", "reload", Tone::Neutral),
            look("Settings", "settings", Tone::Neutral),
            look("Preferences", "adjustments", Tone::Neutral),
            look("Layers", "layers-intersect", Tone::Neutral),
            look("Layout", "layout-grid", Tone::Neutral),
        ],
    },
    Category {
        name: "Data & Operations",
        buttons: &[
            look("Add", "plus", Tone::Success),
            look("Remove", "minus", Tone::Danger),
            look("Delete", "trash", Tone::Danger),
            look("Filter", "filter", Tone::Neutral),
            look("Sort", "sort-ascending", Tone::Neutral),
            look("Sync", "refresh-dot", Tone::Info),
            look("Upload", "upload", Tone::Neutral),
            look("Download", "download", Tone::Neutral),
            look("Cloud", "cloud", Tone::Neutral),
            look("Database", "database", Tone::Neutral),
            look("Connect", "plug", Tone::Success),
            look("Disconnect", "plug-off", Tone::Danger),
        ],
    },
    Category {
        name: "Database",
        buttons: &[
            look("Query", "database-search", Tone::Neutral),
            look("Table", "table", Tone::Neutral),
            look("Schema", "hierarchy-2", Tone::Neutral),
            look("Migration", "database-export", Tone::Neutral),
            look("Backup", "database-export", Tone::Neutral),
            look("Restore", "database-import", Tone::Neutral),
        ],
    },
    Category {
        name: "Cloud & DevOps",
        buttons: &[
            look("Deploy", "rocket", Tone::Accent),
            look("Push", "arrow-move-up", Tone::Neutral),
            look("Pull", "arrow-move-down", Tone::Neutral),
            look("Branch", "git-branch", Tone::Neutral),
            look("Commit", "git-commit", Tone::Neutral),
            look("Merge", "git-merge", Tone::Neutral),
            look("Server", "server-2", Tone::Neutral),
            look("API", "api", Tone::Neutral),
        ],
    },
    Category {
        name: "Action & Execution",
        buttons: &[
            look("Start", "player-play", Tone::Success),
            look("Stop", "player-stop", Tone::Danger),
            look("Force Stop", "player-stop", Tone::Danger),
            look("Steer", "arrow-forward-up", Tone::Info),
            look("Interrupt", "bolt", Tone::Warning),
            look("Queue", "clock", Tone::Neutral),
            look("Play", "player-play", Tone::Neutral),
            look("Pause", "player-pause", Tone::Neutral),
            look("Restart", "rotate-clockwise", Tone::Neutral),
            look("Run", "terminal", Tone::Neutral),
            look("Execute", "bolt", Tone::Neutral),
            look("Apply", "check", Tone::Success),
            look("Submit", "send", Tone::Success),
            look("Send", "send", Tone::Neutral),
            look("Build", "hammer", Tone::Neutral),
            look("Bug", "bug", Tone::Neutral),
        ],
    },
    Category {
        name: "Coding & Debug",
        buttons: &[
            look("Breakpoint", "circle-dot", Tone::Danger),
            look("Step Over", "arrow-bounce", Tone::Neutral),
            look("Step Into", "arrow-down-right", Tone::Neutral),
            look("Step Out", "arrow-up-left", Tone::Neutral),
            look("Log", "list-details", Tone::Neutral),
            look("Terminal", "terminal-2", Tone::Neutral),
            look("Variable", "variable", Tone::Neutral),
            look("Function", "math-function", Tone::Neutral),
        ],
    },
    Category {
        name: "Media & Playback",
        buttons: &[
            look("Mute", "volume-off", Tone::Neutral),
            look("Volume", "volume", Tone::Neutral),
            look("Next", "player-skip-forward", Tone::Neutral),
            look("Prev", "player-skip-back", Tone::Neutral),
            look("Repeat", "repeat", Tone::Neutral),
            look("Shuffle", "arrows-shuffle", Tone::Neutral),
        ],
    },
    Category {
        name: "Security & User",
        buttons: &[
            look("Lock", "lock", Tone::Neutral),
            look("Unlock", "lock-open", Tone::Neutral),
            look("Key", "key", Tone::Neutral),
            look("User", "user", Tone::Neutral),
            look("Users", "users", Tone::Neutral),
            look("Login", "login", Tone::Neutral),
            look("Logout", "logout", Tone::Neutral),
            look("Shield", "shield", Tone::Neutral),
        ],
    },
    Category {
        name: "Communication",
        buttons: &[
            look("Mail", "mail", Tone::Neutral),
            look("Message", "message", Tone::Neutral),
            look("Phone", "phone", Tone::Neutral),
            look("Share", "share", Tone::Neutral),
            look("Heart", "heart", Tone::Danger),
            look("Star", "star", Tone::Warning),
        ],
    },
    Category {
        name: "Navigation & Flow",
        buttons: &[
            look("Up", "arrow-up", Tone::Neutral),
            look("Down", "arrow-down", Tone::Neutral),
            look("Left", "arrow-left", Tone::Neutral),
            look("Right", "arrow-right", Tone::Neutral),
            look("Home", "home", Tone::Neutral),
            look("Menu", "menu-2", Tone::Neutral),
            look("Done", "check", Tone::Success),
            look("View", "eye", Tone::Neutral),
            look("Help", "help", Tone::Neutral),
            look("Details", "info-circle", Tone::Neutral),
            look("Warning", "alert-triangle", Tone::Warning),
        ],
    },
    Category {
        name: "Graph & Canvas",
        buttons: &[
            look("Node", "binary-tree-2", Tone::Neutral),
            look("Topology", "topology-star-3", Tone::Neutral),
            look("Trace", "vector-triangle", Tone::Neutral),
            look("Frame", "frame", Tone::Neutral),
            look("Align", "layout-align-left", Tone::Neutral),
            look("Distribute", "layout-distribute-vertical", Tone::Neutral),
            look("Snap To Grid", "magnet", Tone::Neutral),
            look("Fit View", "arrows-maximize", Tone::Neutral),
            look("Minimap", "map-2", Tone::Neutral),
            look("Focus", "focus-2", Tone::Neutral),
        ],
    },
    Category {
        name: "Charts & Analysis",
        buttons: &[
            look("Bar Chart", "chart-bar", Tone::Neutral),
            look("Line Chart", "chart-line", Tone::Neutral),
            look("Pie Chart", "chart-pie", Tone::Neutral),
            look("Histogram", "chart-histogram", Tone::Neutral),
            look("Scatter", "chart-dots", Tone::Neutral),
            look("Area Chart", "chart-area", Tone::Neutral),
            look("Report", "report-analytics", Tone::Neutral),
            look("Timeline", "timeline", Tone::Neutral),
        ],
    },
    Category {
        name: "Math & Logic",
        buttons: &[
            look("Sum", "sum", Tone::Neutral),
            look("Equals", "equal", Tone::Neutral),
            look("Percentage", "percentage", Tone::Neutral),
            look("Binary", "binary", Tone::Neutral),
            look("Symbols", "math-symbols", Tone::Neutral),
            look("And", "logic-and", Tone::Neutral),
            look("Or", "logic-or", Tone::Neutral),
            look("Not", "logic-not", Tone::Neutral),
            look("Switch", "circuit-switch-open", Tone::Neutral),
        ],
    },
    Category {
        name: "Shapes & Drawing",
        buttons: &[
            look("Shape", "shape", Tone::Neutral),
            look("Line", "line", Tone::Neutral),
            look("Circle", "circle", Tone::Neutral),
            look("Rectangle", "square-rounded", Tone::Neutral),
            look("Polygon", "polygon", Tone::Neutral),
            look("Pen", "ballpen", Tone::Neutral),
            look("Brush", "brush", Tone::Neutral),
            look("Colour Picker", "color-picker", Tone::Neutral),
            look("Palette", "palette", Tone::Neutral),
            look("Crop", "crop", Tone::Neutral),
        ],
    },
    Category {
        name: "Time & Scheduling",
        buttons: &[
            look("Clock", "clock", Tone::Neutral),
            look("Timer", "clock-play", Tone::Neutral),
            look("Calendar", "calendar", Tone::Neutral),
            look("Event", "calendar-event", Tone::Neutral),
            look("Alarm", "alarm", Tone::Neutral),
            look("Waiting", "hourglass", Tone::Warning),
        ],
    },
    Category {
        name: "Status & Notification",
        buttons: &[
            look("Success", "circle-check", Tone::Success),
            look("Error", "circle-x", Tone::Danger),
            look("Info", "alert-circle", Tone::Info),
            look("Alert", "alert-triangle", Tone::Warning),
            look("Pending", "loader", Tone::Neutral),
            look("Progress", "progress", Tone::Neutral),
            look("Notify", "bell", Tone::Neutral),
            look("Silence", "bell-off", Tone::Neutral),
        ],
    },
    Category {
        name: "AI & Automation",
        buttons: &[
            look("AI", "ai", Tone::Neutral),
            look("Robot", "robot", Tone::Neutral),
            look("Wand", "wand", Tone::Accent),
            look("Sparkle", "sparkles", Tone::Accent),
            look("Prompt", "prompt", Tone::Neutral),
            look("Brain", "brain", Tone::Neutral),
            look("Chatbot", "message-chatbot", Tone::Neutral),
            look("CPU", "cpu", Tone::Neutral),
        ],
    },
    Category {
        name: "Measurement & Units",
        buttons: &[
            look("Ruler", "ruler", Tone::Neutral),
            look("Measure", "ruler-measure", Tone::Neutral),
            look("Temperature", "temperature", Tone::Neutral),
            look("Scale", "scale", Tone::Neutral),
            look("Contrast", "contrast", Tone::Neutral),
            look("Droplet", "droplet", Tone::Neutral),
        ],
    },
    Category {
        name: "Media & Capture",
        buttons: &[
            look("Image", "photo", Tone::Neutral),
            look("Video", "video", Tone::Neutral),
            look("Audio", "music", Tone::Neutral),
            look("Camera", "camera", Tone::Neutral),
            look("Sound File", "file-music", Tone::Neutral),
            look("Adjust", "adjustments-alt", Tone::Neutral),
        ],
    },
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_list_has_a_label_twice() {
        for list in [BUTTONS, ICON_BUTTONS] {
            let mut labels: Vec<_> = list.iter().flat_map(|c| c.buttons).map(|b| b.label).collect();
            let all = labels.len();
            labels.sort_unstable();
            labels.dedup();
            assert_eq!(labels.len(), all);
        }
    }

    #[test]
    fn a_label_finds_its_look_in_its_own_list_first() {
        let icon = |label, icon_only| of_label(label, icon_only).map(|b| b.icon);
        assert_eq!((icon("Apply", false), icon("Apply", true)), (Some("circle-check"), Some("check")));
        assert_eq!((icon("Ruler", false), icon("Rename", true)), (Some("ruler"), Some("cursor-text")));
        assert_eq!(icon("My own", false), None);
    }

    #[test]
    fn a_tone_reads_back_its_name() {
        for (name, tone) in Tone::ALL {
            assert_eq!((Tone::parse(name), tone.name()), (Some(tone), name));
        }
        assert_eq!(Tone::parse("red"), None);
    }
}
