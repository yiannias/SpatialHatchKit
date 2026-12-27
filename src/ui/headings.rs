use super::library::{self, Libraries};
use crate::model::catalog::LibrarySection;
use crate::ui::{HatchEvent, HatchHost, ListHeading, MenuAction, MenuItem};
use egui::{Id, Modifiers, PointerButton, Pos2, Rect, Response, Sense, Ui};
use spatial_ui_kit::navigation::{self, TreeRow, TreeRowResponse};
use spatial_ui_kit::style_list as kit;
use spatial_ui_kit::tooltips::ResponseTooltipExt;

const MENU_KEY: &str = "hatch_list_heading_menu";
pub(super) const FIRST_HEADING_ACTION: u32 = 1 << 31;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Command {
    Host(u32),
    Rename,
    MoveUp,
    MoveDown,
    Remove,
}

#[derive(Clone, Debug)]
struct OpenMenu {
    heading: ListHeading,
    commands: Vec<(u32, Command)>,
    fallback_at: Option<Pos2>,
}

#[derive(Clone, Debug)]
struct Rename {
    library: String,
    text: String,
    focus: bool,
}

#[derive(Clone, Debug, Default)]
pub(super) struct State {
    menu: Option<OpenMenu>,
    rename: Option<Rename>,
    focused: Option<(String, Id)>,
    dragging: Option<String>,
}

pub(super) fn reset(ctx: &egui::Context) {
    kit::cancel_host_menu(ctx, MENU_KEY);
}

impl State {
    pub(super) fn busy(&self) -> bool {
        self.menu.is_some() || self.rename.is_some()
    }
}

pub(super) struct Headings<'a> {
    state: &'a mut State,
    host: &'a dyn HatchHost,
    libraries: &'a Libraries<'a>,
    sections: &'a [LibrarySection<'a>],
    show_drawing: bool,
    targets: Vec<(usize, Rect)>,
    events: Vec<HatchEvent>,
}

impl<'a> Headings<'a> {
    pub(super) fn new(
        ctx: &egui::Context,
        state: &'a mut State,
        host: &'a dyn HatchHost,
        libraries: &'a Libraries<'a>,
        show_drawing: bool,
    ) -> Self {
        let sections = libraries.named();
        let mut headings = Self {
            state,
            host,
            libraries,
            sections,
            show_drawing,
            targets: Vec::new(),
            events: Vec::new(),
        };
        if headings
            .state
            .menu
            .as_ref()
            .is_some_and(|menu| !headings.visible(&menu.heading))
        {
            headings.state.menu = None;
            reset(ctx);
        }
        if let Some((_, MenuAction::Extra(id))) = kit::take_host_menu_reply(ctx, MENU_KEY)
            && let Some(menu) = headings.state.menu.take()
            && let Some((_, command)) = menu.commands.iter().find(|(action, _)| *action == id)
        {
            headings.choose(&menu.heading, *command);
        }
        if headings
            .state
            .menu
            .as_ref()
            .is_some_and(|menu| menu.fallback_at.is_none())
            && !kit::host_menu_is_open(ctx, MENU_KEY)
        {
            headings.state.menu = None;
        }
        if headings.state.rename.as_ref().is_some_and(|rename| {
            !sections
                .iter()
                .any(|section| section.id == rename.library && section.can_rename)
        }) {
            headings.state.rename = None;
        }
        if headings.state.menu.is_none()
            && headings.state.rename.is_none()
            && let Some((library, id)) = &headings.state.focused
            && ctx.memory(|memory| memory.has_focus(*id))
            && let Some(section) = sections.iter().find(|s| &s.id == library && s.can_rename)
            && ctx.input_mut(|input| input.consume_key(Modifiers::NONE, egui::Key::F2))
        {
            headings.start_rename(section);
        }
        if headings.state.busy() {
            kit::claim_escape(ctx);
        }
        headings
    }

    pub(super) fn events(self) -> Vec<HatchEvent> {
        self.events
    }

    pub(super) fn interact(&mut self, ui: &Ui, heading: &ListHeading, response: &Response) {
        self.interact_labeled(ui, heading, response, heading_label(heading));
    }

    pub(super) fn plain(&mut self, ui: &Ui, heading: &ListHeading, label: &str, rect: Rect) {
        if self.host.heading_hint(heading).is_none() && self.host.heading_menu(heading).is_empty() {
            return;
        }
        let response = ui.interact(rect, ui.scope_id().with(heading), Sense::click());
        self.interact_labeled(ui, heading, &response, label);
    }

    fn interact_labeled(
        &mut self,
        ui: &Ui,
        heading: &ListHeading,
        response: &Response,
        label: &str,
    ) {
        if let Some(hint) = self.host.heading_hint(heading) {
            let _ = response.clone().hover_hint(hint);
        }
        if !response.secondary_clicked() {
            return;
        }
        let choices = self.choices(heading);
        if choices.is_empty() {
            return;
        }
        let (items, commands) = menu_items(choices);
        let position = response
            .interact_pointer_pos()
            .unwrap_or(response.rect.center());
        let native = kit::offer_host_menu(
            ui.ctx(),
            MENU_KEY,
            label.to_owned(),
            position,
            items,
            &mut |request| self.host.show_pattern_menu(request),
        );
        self.state.menu = Some(OpenMenu {
            heading: heading.clone(),
            commands,
            fallback_at: (!native).then_some(position),
        });
        kit::claim_escape(ui.ctx());
    }

    pub(super) fn folder_item(&self) -> Option<u32> {
        self.host.my_patterns_folder_item()
    }

    pub(super) fn folder_button(&mut self, ui: &Ui, rect: Rect, scale: f32, id: u32) {
        let heading = ListHeading::MyPatterns;
        let hint = self
            .host
            .heading_menu(&heading)
            .into_iter()
            .find(|item| item.id == id);
        // A host item that is disabled still shows its hint, but the button
        // takes no clicks and draws in the weak ink.
        let enabled = hint.as_ref().is_none_or(|item| item.enabled);
        let mut button = ui.interact(
            rect,
            ui.scope_id().with("my_patterns_folder"),
            if enabled { Sense::click() } else { Sense::hover() },
        );
        if let Some(item) = hint {
            button.widget_info(|| {
                egui::WidgetInfo::labeled(egui::Role::Button, enabled, &item.label)
            });
            button = button.hover_hint(item.label);
        }
        if button.hovered() && enabled {
            ui.painter().rect_filled(
                rect,
                4.0 * scale,
                spatial_ui_kit::list_rows::picked_fill(ui),
            );
        }
        let ink = if enabled {
            ui.style().interact(&button).fg_stroke.color
        } else {
            ui.visuals().weak_text_color()
        };
        let art = Rect::from_center_size(rect.center(), egui::vec2(14.0, 11.0) * scale);
        if !spatial_ui_kit::tool_icons::draw(ui.painter(), art, "folder", ink) {
            library::paint_folder_glyph(ui.painter(), art, ink, scale);
        }
        if button.clicked() {
            self.events.push(HatchEvent::HeadingMenu { heading, id });
        }
    }

    pub(super) fn named(
        &mut self,
        ui: &mut Ui,
        index: usize,
        mut row: TreeRow<'_>,
        scale: f32,
    ) -> TreeRowResponse {
        let section = &self.sections[index];
        let heading = ListHeading::Library(section.id.clone());
        let editing = self
            .state
            .rename
            .as_ref()
            .is_some_and(|edit| edit.library == section.id);
        if editing {
            row.label = "";
        }
        let mut drawn = navigation::draggable_tree_heading(ui, row, scale);
        self.targets.push((index, drawn.response.interact_rect));
        if editing {
            drawn.toggled = false;
            drawn.clicked = false;
            self.edit(ui, drawn.rect, scale, section.heading);
        } else {
            self.interact_labeled(ui, &heading, &drawn.response, section.heading);
            if drawn.response.has_focus() {
                self.state.focused = Some((section.id.clone(), drawn.response.id));
            }
            if drawn.response.drag_started_by(PointerButton::Primary) {
                self.state.dragging = Some(section.id.clone());
            }
        }
        drawn
    }

    fn start_rename(&mut self, section: &LibrarySection<'_>) {
        self.state.rename = Some(Rename {
            library: section.id.clone(),
            text: section.heading.to_owned(),
            focus: true,
        });
    }

    fn edit(&mut self, ui: &mut Ui, rect: Rect, scale: f32, heading: &str) {
        let Some(edit) = &mut self.state.rename else {
            return;
        };
        let area = Rect::from_min_max(
            rect.left_top() + egui::vec2(22.0, 2.0) * scale,
            rect.right_bottom() - egui::vec2(4.0, 2.0) * scale,
        );
        let id = ui.scope_id().with("rename_heading");
        let cancel = ui.input_mut(|input| input.consume_key(Modifiers::NONE, egui::Key::Escape));
        let enter = ui.input_mut(|input| input.consume_key(Modifiers::NONE, egui::Key::Enter));
        let mut field = ui.new_child(egui::UiBuilder::new().max_rect(area));
        field.set_clip_rect(area.intersect(ui.clip_rect()));
        let text = field.add_sized(
            area.size().max(egui::Vec2::ZERO),
            egui::TextEdit::singleline(&mut edit.text).id(id),
        );
        if std::mem::take(&mut edit.focus) {
            text.request_focus();
            if let Some(mut state) = egui::TextEdit::load_state(ui.ctx(), id) {
                let range = egui::text::CCursorRange::two(
                    egui::text::CCursor::new(0),
                    egui::text::CCursor::new(edit.text.chars().count()),
                );
                state.cursor.set_char_range(Some(range));
                state.store(ui.ctx(), id);
            }
        }
        // Enter, or a click elsewhere (focus left), commits; Escape cancels.
        let commit = !cancel && (enter || text.lost_focus());
        let name = edit.text.trim();
        if commit && !name.is_empty() && name != heading {
            self.events.push(HatchEvent::RenameLibrary {
                library: edit.library.clone(),
                name: name.to_owned(),
            });
        }
        if cancel || commit {
            text.surrender_focus();
            self.state.rename = None;
            ui.ctx().request_repaint();
        }
    }

    fn visible(&self, heading: &ListHeading) -> bool {
        match heading {
            ListHeading::MyPatterns => true,
            ListHeading::ThisDrawing => self.show_drawing,
            ListHeading::Library(id) => match self.libraries {
                Libraries::Legacy(folders) => folders.is_some() && id.is_empty(),
                Libraries::Named(_) => self.section(heading).is_some(),
            },
        }
    }

    fn choices(&self, heading: &ListHeading) -> Vec<(Command, String, bool)> {
        let mut choices: Vec<_> = self
            .host
            .heading_menu(heading)
            .into_iter()
            .map(|item| (Command::Host(item.id), item.label, item.enabled))
            .collect();
        if let Some((index, section)) = self.section(heading) {
            if section.can_rename {
                choices.push((Command::Rename, "Rename".into(), true));
            }
            choices.push((Command::MoveUp, "Move Up".into(), index > 0));
            choices.push((
                Command::MoveDown,
                "Move Down".into(),
                index + 1 < self.sections.len(),
            ));
            if section.can_remove {
                choices.push((Command::Remove, "Remove from List".into(), true));
            }
        }
        choices
    }

    fn section(&self, heading: &ListHeading) -> Option<(usize, &'a LibrarySection<'a>)> {
        let ListHeading::Library(id) = heading else {
            return None;
        };
        self.sections
            .iter()
            .enumerate()
            .find(|(_, section)| &section.id == id)
    }

    fn choose(&mut self, heading: &ListHeading, command: Command) {
        match command {
            Command::Host(id) => {
                if self
                    .host
                    .heading_menu(heading)
                    .iter()
                    .any(|item| item.id == id && item.enabled)
                {
                    self.events.push(HatchEvent::HeadingMenu {
                        heading: heading.clone(),
                        id,
                    });
                }
            }
            _ => {
                let Some((index, section)) = self.section(heading) else {
                    return;
                };
                match command {
                    Command::Rename if section.can_rename => self.start_rename(section),
                    Command::MoveUp if index > 0 => self.move_library(index, index - 1),
                    Command::MoveDown if index + 1 < self.sections.len() => {
                        self.move_library(index, index + 1);
                    }
                    Command::Remove if section.can_remove => {
                        self.events.push(HatchEvent::RemoveLibrary {
                            library: section.id.clone(),
                        })
                    }
                    _ => {}
                }
            }
        }
    }

    pub(super) fn finish_drag(&mut self, ui: &Ui) {
        let Some(id) = &self.state.dragging else {
            return;
        };
        let from = self.sections.iter().position(|section| &section.id == id);
        let (pointer, released, down) = ui.input(|input| {
            (
                input.pointer.interact_pos(),
                input.pointer.button_released(PointerButton::Primary),
                input.pointer.button_down(PointerButton::Primary),
            )
        });
        if let Some(from) = from
            && let Some(pointer) = pointer
            && let Some((to, line_y, rect)) = drop_target(from, pointer, &self.targets)
        {
            if released {
                self.move_library(from, to);
            } else {
                ui.painter().hline(
                    rect.x_range(),
                    line_y,
                    egui::Stroke::new(2.0, ui.visuals().selection.stroke.color),
                );
                ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
            }
        }
        if !down || from.is_none() {
            self.state.dragging = None;
        }
    }

    fn move_library(&mut self, from: usize, index: usize) {
        self.events.push(HatchEvent::MoveLibrary {
            library: self.sections[from].id.clone(),
            index,
        });
    }

    pub(super) fn popup(&mut self, ui: &Ui) {
        let Some(menu) = self.state.menu.clone() else {
            return;
        };
        let Some(at) = menu.fallback_at else { return };
        let choices = self.choices(&menu.heading);
        if choices.is_empty() {
            self.state.menu = None;
            return;
        }
        let items = choices
            .into_iter()
            .filter_map(|(command, label, enabled)| {
                let (id, _) = menu
                    .commands
                    .iter()
                    .find(|(_, candidate)| *candidate == command)?;
                Some(MenuItem::action(MenuAction::Extra(*id), label, enabled))
            })
            .collect::<Vec<_>>();
        let parent = ui.layer_id();
        let area = egui::Area::new(ui.scope_id().with(MENU_KEY))
            .order(spatial_ui_kit::layers::popup_order(parent))
            .fade_in(false)
            .fixed_pos(at)
            .show(ui.ctx(), |ui| {
                egui::Frame::menu(ui.style())
                    .show(ui, |ui| {
                        ui.set_min_width(110.0);
                        draw_items(ui, &items, MENU_KEY)
                    })
                    .inner
            });
        spatial_ui_kit::layers::keep_above(ui.ctx(), parent, area.response.layer_id);
        let outside = ui.input(|input| {
            input.pointer.any_pressed()
                && input
                    .pointer
                    .interact_pos()
                    .is_some_and(|pos| !area.response.rect.contains(pos))
        });
        let escape = ui.input_mut(|input| input.consume_key(Modifiers::NONE, egui::Key::Escape));
        if let Some(MenuAction::Extra(id)) = area.inner
            && let Some((_, command)) = menu.commands.iter().find(|(action, _)| *action == id)
        {
            self.choose(&menu.heading, *command);
            self.state.menu = None;
            ui.ctx().request_repaint();
        } else if outside || escape {
            self.state.menu = None;
        }
    }
}

fn heading_label(heading: &ListHeading) -> &str {
    match heading {
        ListHeading::MyPatterns => "My Patterns",
        ListHeading::ThisDrawing => "This Drawing",
        ListHeading::Library(_) => "Library",
    }
}

fn menu_items(choices: Vec<(Command, String, bool)>) -> (Vec<MenuItem>, Vec<(u32, Command)>) {
    let host_ids = choices
        .iter()
        .filter_map(|(command, _, _)| match command {
            Command::Host(id) => Some(*id),
            _ => None,
        })
        .collect::<std::collections::HashSet<_>>();
    let mut ids = (FIRST_HEADING_ACTION..=u32::MAX).filter(|id| !host_ids.contains(id));
    let mut items = Vec::with_capacity(choices.len());
    let mut commands = Vec::with_capacity(choices.len());
    for (command, label, enabled) in choices {
        let id = ids
            .next()
            .expect("heading menu fits in the action ID range");
        items.push(MenuItem::action(MenuAction::Extra(id), label, enabled));
        commands.push((id, command));
    }
    (items, commands)
}

fn drop_target(
    from: usize,
    pointer: Pos2,
    targets: &[(usize, Rect)],
) -> Option<(usize, f32, Rect)> {
    let &(index, rect) = targets
        .iter()
        .find(|(index, rect)| *index != from && rect.is_positive() && rect.contains(pointer))?;
    let line_y = if index > from {
        rect.bottom()
    } else {
        rect.top()
    };
    Some((index, line_y, rect))
}

pub(super) fn draw_items(ui: &mut Ui, items: &[MenuItem], menu_key: &str) -> Option<MenuAction> {
    for item in items {
        match item {
            MenuItem::Action {
                action,
                label,
                enabled,
            } => {
                if ui
                    .add_enabled(*enabled, egui::Button::new(label).frame(false))
                    .clicked()
                {
                    return Some(*action);
                }
            }
            MenuItem::Submenu {
                label,
                enabled,
                items,
            } => {
                let choice = ui
                    .add_enabled_ui(*enabled, |ui| {
                        ui.menu_button(label, |ui| {
                            let choice = draw_items(ui, items, menu_key);
                            kit::keep_row_menu_open_over(ui, menu_key, ui.min_rect());
                            choice
                        })
                        .inner
                        .flatten()
                    })
                    .inner;
                if choice.is_some() {
                    return choice;
                }
            }
            MenuItem::Separator => {
                ui.separator();
            }
            _ => {}
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_drop_line_marks_where_the_library_will_land() {
        let row = |y| Rect::from_min_size(egui::pos2(10.0, y), egui::vec2(100.0, 28.0));
        let first = row(70.0);
        let second = row(110.0);
        let targets = [(0, first), (1, second)];
        assert_eq!(
            drop_target(1, first.center(), &targets),
            Some((0, first.top(), first))
        );
        assert_eq!(
            drop_target(0, second.center(), &targets),
            Some((1, second.bottom(), second))
        );
        assert_eq!(drop_target(0, row(30.0).center(), &targets), None);
        assert_eq!(drop_target(0, first.center(), &targets), None);
    }
}
