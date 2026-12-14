//! Right-click menus of the terminal and the editor: the usual commands of
//! each (copy, paste, split, find…) with their shortcuts on the right.

use super::*;

impl App {
    /// A menu row for action `name`, with its shortcut.
    fn act(&self, label: &str, name: &'static str) -> (String, MenuAction) {
        let key = self.shortcut_for(name);
        let label = if key.is_empty() { label.to_string() } else { format!("{label}\t{key}") };
        (label, MenuAction::Act(name))
    }

    /// An editor command row, with the shortcut it has in the editor.
    fn edit(label: &str, c: char, key: &str) -> (String, MenuAction) {
        (format!("{label}\t{key}"), MenuAction::Edit(c))
    }

    fn separator() -> (String, MenuAction) {
        (String::new(), MenuAction::Header)
    }

    /// Right click on the terminal: on a pane without the focus, it gets it
    /// first.
    pub(super) fn terminal_menu(&mut self, x: f32, y: f32) {
        if let Some(t) = self.layout().and_then(|l| self.pane_at(&l, x, y)).filter(|t| Some(*t) != self.active_tab()) {
            self.select_pane(t);
        }
        self.focus_editor = false;
        let split = self.pane_group().is_some();
        let mut items = Vec::new();
        if self.selection.is_some() {
            items.push(self.act("Copy", "copy"));
        }
        items.push(self.act("Paste", "paste"));
        items.push(Self::separator());
        items.push(self.act("Split Right", "split_right"));
        items.push(self.act("Split Down", "split_down"));
        items.push(if split { self.act("Close Pane", "close_tab") } else { self.act("Close Tab", "close_tab") });
        items.push(self.act("New Tab", "new_tab"));
        items.push(Self::separator());
        items.push(self.act("Find…", "find"));
        items.push(self.act("Copy Output of Last Command", "copy_last_output"));
        items.push(self.act("Clear Scrollback", "clear_scrollback"));
        self.menu = Some(ContextMenu::new(x, y, items));
        self.redraw();
    }

    /// Right click on the editor's text: the cursor goes there unless the
    /// click is inside the selection (so Cut / Copy act on it).
    pub(super) fn editor_menu(&mut self, x: f32, y: f32) {
        self.focus_editor = true;
        self.close_completion();
        let at = self.editor_char_at(x, y);
        let preview = self.md_previewing();
        if let (Some(c), Some(ed)) = (at, self.active_editor()) {
            let inside = ed.ranges().iter().any(|&(s, e)| s < e && c >= s && c <= e);
            if !inside {
                ed.single();
                ed.set_cursor(c, false);
            }
        }
        let mut items = Vec::new();
        if !preview {
            items.push(Self::edit("Undo", 'z', "⌘Z"));
            items.push(Self::edit("Redo", 'Z', "⇧⌘Z"));
            items.push(Self::separator());
            items.push(Self::edit("Cut", 'x', "⌘X"));
        }
        items.push(Self::edit("Copy", 'c', "⌘C"));
        if !preview {
            items.push(Self::edit("Paste", 'v', "⌘V"));
        }
        items.push(Self::edit("Select All", 'a', "⌘A"));
        if !preview {
            items.push(Self::separator());
            items.push(self.act("Go to Definition", "goto_definition"));
            items.push(self.act("Find Usages", "find_usages"));
            items.push(Self::edit("Toggle Comment", '/', "⌘/"));
        }
        items.push(Self::separator());
        items.push(self.act("Find…", "find"));
        if !preview {
            items.push(self.act("Replace…", "replace"));
        }
        self.menu = Some(ContextMenu::new(x, y, items));
        self.redraw();
    }
}
