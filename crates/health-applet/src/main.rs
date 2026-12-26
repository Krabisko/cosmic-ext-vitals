//! Panel applet: a status icon and a popup. It only talks to the daemon.
use cosmic::app::{Core, Task};
use cosmic::iced::core::window;
use cosmic::iced::futures::StreamExt;
use cosmic::iced::window::Id;
use cosmic::iced::core::text::Wrapping;
use cosmic::iced::{Alignment, Background, Border, Color, Length, Rectangle, Subscription};
use cosmic::prelude::*;
use cosmic::surface::action::{app_popup, destroy_popup};
use cosmic::widget;
use health_core::model::{Level, Snapshot};
use health_core::view::{self, Status};
use health_core::{client, now};

const ID: &str = "com.krabisko.CosmicExtHealthchecker.Applet";
const APP: &str = "cosmic-ext-healthchecker";

struct Applet {
    core: Core,
    popup: Option<Id>,
    snapshot: Option<Snapshot>,
}

#[derive(Clone, Debug)]
enum Message {
    PopupClosed(Id),
    Surface(cosmic::surface::Action<Message>),
    Data(Box<Option<Snapshot>>),
    Refresh,
    Acknowledge(String),
    OpenApp,
    Done,
}

fn icon(status: Status) -> widget::icon::Handle {
    let bytes: &'static [u8] = match status {
        Status::Ok => include_bytes!("../icons/ok-symbolic.svg"),
        Status::Attention => include_bytes!("../icons/attention-symbolic.svg"),
        Status::Critical => include_bytes!("../icons/critical-symbolic.svg"),
        Status::NoData => include_bytes!("../icons/nodata-symbolic.svg"),
        Status::NoService => include_bytes!("../icons/noservice-symbolic.svg"),
    };
    let mut handle = widget::icon::from_svg_bytes(bytes);
    handle.symbolic = true;
    handle
}

/// The same 10 px status dot as the Pulse applet, in the theme's colours.
fn dot<'a>(level: Level) -> widget::Container<'a, Message, cosmic::Theme, cosmic::Renderer> {
    widget::container(widget::Space::new().width(Length::Fixed(10.0)).height(Length::Fixed(10.0))).class(cosmic::style::Container::custom(move |theme| {
        let t = theme.cosmic();
        let color: Color = match level {
            Level::Ok => t.success_color().into(),
            Level::Attention => t.warning_color().into(),
            Level::Critical => t.destructive_color().into(),
            Level::Unknown => t.background(false).component.on.into(),
        };
        cosmic::iced::widget::container::Style {
            background: Some(Background::Color(color)),
            border: Border { radius: 5.0.into(), ..Default::default() },
            ..Default::default()
        }
    }))
}

/// The app next to this binary, else the one in PATH.
fn open_app() {
    let next_to_me = std::env::current_exe().ok().map(|p| p.with_file_name(APP)).filter(|p| p.exists());
    let _ = tokio::process::Command::new(next_to_me.unwrap_or_else(|| APP.into())).spawn();
}

impl Applet {
    /// Laid out like the Pulse applet: compact rows, status dots, standard buttons.
    fn popup_view(&self) -> Element<'_, Message> {
        // Long unit names have no spaces to break at and would run under the button.
        let wrap = Wrapping::WordOrGlyph;
        let mut column = widget::column::with_capacity(12).spacing(8).padding(12).width(Length::Fixed(340.0));
        let Some(s) = &self.snapshot else {
            return column
                .push(widget::text::body(view::headline(None)))
                .push(widget::button::standard("Open Health Checker").on_press(Message::OpenApp))
                .into();
        };
        let active: Vec<_> = s.findings.iter().filter(|f| !f.acked).collect();
        if active.is_empty() || view::status(Some(s)) == Status::NoData {
            column = column.push(widget::text::body(view::headline(Some(s))));
        }
        for f in active.iter().take(3) {
            column = column.push(widget::row::with_capacity(3)
                .push(dot(f.level))
                .push(widget::column::with_capacity(2)
                    .push(widget::text::body(f.title.clone()).wrapping(wrap))
                    .push(widget::text::caption(f.advice.clone()).wrapping(wrap))
                    .width(Length::Fill))
                .push(widget::button::standard("Ignore").on_press(Message::Acknowledge(f.id.clone())))
                .spacing(8)
                .align_y(Alignment::Center));
        }
        if active.len() > 3 {
            column = column.push(widget::text::caption(format!("+ {} more in the app", active.len() - 3)));
        }
        let mut drives = widget::column::with_capacity(s.drives.len()).spacing(8);
        for d in &s.drives {
            // A word as well as the colour whenever something is off.
            let note = if d.updated == 0 {
                "no data".to_string()
            } else if d.level != Level::Ok {
                view::word(d.level).to_string()
            } else if now().saturating_sub(d.updated) > 7200 {
                format!("data {}", view::age(now(), d.updated))
            } else {
                d.wear_percent.map_or_else(String::new, |w| format!("{w} % worn"))
            };
            drives = drives.push(widget::row::with_capacity(4)
                .push(dot(d.level))
                .push(widget::text::body(d.name.clone()).wrapping(wrap).width(Length::Fill))
                .push(widget::text::caption(note))
                .push(widget::text::caption(d.temp_c.map_or_else(String::new, |t| format!("{t} °C"))))
                .spacing(8)
                .align_y(Alignment::Center));
        }
        // Many drives must not push the buttons off the screen.
        column = column.push(widget::container(widget::scrollable(drives)).max_height(360.0));
        column
            .push(widget::text::caption(format!("Checked {}", view::age(now(), s.taken_at))))
            .push(widget::row::with_capacity(2)
                .push(widget::button::standard("Open Health Checker").on_press(Message::OpenApp))
                .push(widget::button::standard("Refresh").on_press(Message::Refresh))
                .spacing(8))
            .into()
    }
}

impl cosmic::Application for Applet {
    type Executor = cosmic::SingleThreadExecutor;
    type Flags = ();
    type Message = Message;
    const APP_ID: &'static str = ID;

    fn core(&self) -> &Core {
        &self.core
    }

    fn core_mut(&mut self) -> &mut Core {
        &mut self.core
    }

    fn init(core: Core, (): ()) -> (Self, Task<Message>) {
        (Applet { core, popup: None, snapshot: None }, Task::none())
    }

    fn on_close_requested(&self, id: window::Id) -> Option<Message> {
        Some(Message::PopupClosed(id))
    }

    fn subscription(&self) -> Subscription<Message> {
        Subscription::run(|| client::updates().map(|s| Message::Data(Box::new(s))))
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::PopupClosed(id) => {
                if self.popup == Some(id) {
                    self.popup = None;
                }
            }
            Message::Surface(a) => return cosmic::task::message(cosmic::Action::Surface(a)),
            Message::Data(s) => self.snapshot = *s,
            Message::Refresh => return cosmic::task::future(async { client::refresh().await; Message::Done }),
            Message::Acknowledge(id) => return cosmic::task::future(async { client::acknowledge(id).await; Message::Done }),
            Message::OpenApp => open_app(),
            Message::Done => {}
        }
        Task::none()
    }

    fn view(&self) -> Element<'_, Message> {
        let have_popup = self.popup;
        let button = self.core.applet.icon_button_from_handle(icon(view::status(self.snapshot.as_ref()))).on_press_with_rectangle(move |offset, bounds| {
            if let Some(id) = have_popup {
                return Message::Surface(destroy_popup(id));
            }
            Message::Surface(app_popup::<Applet>(
                |_| Default::default(),
                move |state: &mut Applet| {
                    let new_id = Id::unique();
                    state.popup = Some(new_id);
                    let mut settings = state.core.applet.get_popup_settings(state.core.main_window_id().expect("applet has a main window"), new_id, None, None, None);
                    settings.positioner.anchor_rect = Rectangle { x: (bounds.x - offset.x) as i32, y: (bounds.y - offset.y) as i32, width: bounds.width as i32, height: bounds.height as i32 };
                    settings
                },
                Some(Box::new(move |state: &Applet| Element::from(state.core.applet.popup_container(state.popup_view())).map(cosmic::Action::App))),
            ))
        });
        Element::from(self.core.applet.applet_tooltip::<Message>(button, view::headline(self.snapshot.as_ref()), self.popup.is_some(), Message::Surface, None))
    }

    fn view_window(&self, _id: Id) -> Element<'_, Message> {
        "".into()
    }

    fn style(&self) -> Option<cosmic::iced::theme::Style> {
        Some(cosmic::applet::style())
    }
}

fn main() -> cosmic::iced::Result {
    cosmic::applet::run::<Applet>(())
}
