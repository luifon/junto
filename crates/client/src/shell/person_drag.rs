//! A person dragged from a voice channel uses the same actions as the keyboard menu.
use crate::state::person_drop::{PersonDrag, PersonDrop};
use crate::theme::{theme, u};
use crate::ui::StyleExt;
use gpui::{
    Context, Hsla, InteractiveElement, IntoElement, ParentElement, Render, SharedString, Styled,
    Window, div,
};
use junto_client_core::protocol::ids::ChannelId;

pub(super) struct DragLabel(pub(super) SharedString);
impl Render for DragLabel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = theme(cx);
        div()
            .px(u(10.0))
            .py(u(6.0))
            .rounded(u(theme.metrics.radius))
            .bg(gpui::Hsla::from(theme.colors.limestone))
            .typeface(theme.types.name, &theme)
            .ink(theme.colors.ink)
            .child(self.0.clone())
    }
}
impl super::Shell {
    /// The one drop target of a call in the channel list. It covers the name row and the rows
    /// under it, and lies above them, because the row of the selected channel and the row
    /// under the pointer have a ground of their own. It takes no press: the rows under it get
    /// every event of the pointer.
    pub(super) fn person_drop_target(
        &self,
        channel_id: ChannelId,
        theme: &crate::theme::Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let state = self.state.clone();
        let (colour, ring) = (theme.colors.terracotta_deep, theme.metrics.focus_ring);
        div()
            .id(SharedString::from(format!("person-drop:{channel_id}")))
            .debug_selector(move || format!("person-drop:{channel_id}"))
            .absolute()
            .inset_0()
            .can_drop(move |value, _, cx| {
                value.downcast_ref::<PersonDrag>().is_some_and(|person| {
                    let view = state.read(cx).view();
                    view.person_drop(*person, channel_id).is_some()
                })
            })
            .drag_over::<PersonDrag>(move |style, _, _, _| {
                style
                    .bg(Hsla::from(colour).opacity(0.14))
                    .shadow(crate::ui::focus_ring_inside(colour, ring))
            })
            .on_drop(cx.listener(move |this, person: &PersonDrag, _, cx| {
                this.drop_person(*person, channel_id, cx)
            }))
    }

    pub(super) fn drop_person(
        &mut self,
        person: PersonDrag,
        destination: ChannelId,
        cx: &mut Context<Self>,
    ) {
        self.state.update(cx, |state, cx| {
            match state.view().person_drop(person, destination) {
                Some(PersonDrop::Invite) => state.invite(person.account_id, cx),
                Some(PersonDrop::Move) => state.move_person(
                    (person.server_id, person.channel_id),
                    person.account_id,
                    destination,
                    cx,
                ),
                None => {}
            }
        });
    }
}
