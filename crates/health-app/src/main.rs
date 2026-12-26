//! The full window: overview, drives and sensors, all read from the daemon.
use cosmic::app::{Core, CosmicFlags, Settings, Task};
use cosmic::iced::futures::StreamExt;
use cosmic::iced::{Alignment, Length, Size, Subscription};
use cosmic::prelude::*;
use cosmic::widget::{self, nav_bar, settings};
use health_core::model::{Drive, DriveKind, Snapshot};
use health_core::view::{self, word};
use health_core::{client, now};

#[derive(Clone, Copy)]
enum Page {
    Overview,
    Drives,
    Sensors,
}

struct Flags;

impl CosmicFlags for Flags {
    type SubCommand = String;
    type Args = Vec<String>;
}

struct App {
    core: Core,
    nav: nav_bar::Model,
    snapshot: Option<Snapshot>,
}

#[derive(Clone, Debug)]
enum Message {
    Data(Box<Option<Snapshot>>),
    Refresh,
    Acknowledge(String),
    Done,
}

fn overview(s: &Snapshot) -> Vec<Element<'_, Message>> {
    let mut findings = settings::section().title("Findings");
    if s.findings.is_empty() {
        findings = findings.add(widget::text::body("Nothing to report."));
    }
    for f in &s.findings {
        let control: Element<'_, Message> = if f.acked {
            widget::text::caption("ignored until it gets worse").into()
        } else {
            widget::button::standard("Ignore").on_press(Message::Acknowledge(f.id.clone())).into()
        };
        findings = findings.add(settings::item::builder(format!("{}: {}", word(f.level), f.title)).description(f.advice.as_str()).control(control));
    }
    let mut system = settings::section().title("System");
    for i in &s.system {
        system = system.add(settings::item(i.label.as_str(), widget::text::body(format!("{}  ·  {}", i.value, word(i.level)))));
    }
    vec![findings.into(), system.into()]
}

fn drive(d: &Drive) -> Element<'_, Message> {
    let kind = match d.kind {
        DriveKind::Hdd => "Hard disk",
        DriveKind::Ssd => "SATA SSD",
        DriveKind::Nvme => "NVMe SSD",
    };
    let mut section = settings::section()
        .title(format!("{}  ·  {kind}  ·  {}", d.name, word(d.level)))
        .add(settings::item("Data", widget::text::body(view::age(now(), d.updated))));
    let summary = [
        ("Temperature", d.temp_c.map(|t| format!("{t} °C"))),
        ("Powered on", d.power_on_hours.map(|h| format!("{h} h"))),
    ];
    for (label, value) in summary {
        section = section.add(settings::item(label, widget::text::body(value.unwrap_or_else(|| "not reported".into()))));
    }
    for (name, value) in &d.attributes {
        section = section.add(settings::item(name.as_str(), widget::text::body(value.as_str())));
    }
    section.into()
}

fn sensors(s: &Snapshot) -> Vec<Element<'_, Message>> {
    let list = |title: &'static str, trusted: bool| {
        let mut section = settings::section().title(title);
        for sensor in s.sensors.iter().filter(|x| x.trusted == trusted) {
            section = section.add(settings::item(format!("{} · {}", sensor.chip, sensor.label), widget::text::body(sensor.value.as_str())));
        }
        section.into()
    };
    vec![list("Sensors", true), list("Unverified sensors (never raise an alarm)", false)]
}

impl App {
    fn page(&self) -> Page {
        self.nav.active_data::<Page>().copied().unwrap_or(Page::Overview)
    }
}

impl cosmic::Application for App {
    type Executor = cosmic::executor::Default;
    type Flags = Flags;
    type Message = Message;
    const APP_ID: &'static str = health_core::APP_ID;

    fn core(&self) -> &Core {
        &self.core
    }

    fn core_mut(&mut self) -> &mut Core {
        &mut self.core
    }

    fn init(core: Core, _: Flags) -> (Self, Task<Message>) {
        let mut nav = nav_bar::Model::default();
        for (title, icon, page) in [("Overview", "emblem-ok-symbolic", Page::Overview), ("Drives", "drive-harddisk-symbolic", Page::Drives), ("Sensors", "utilities-system-monitor-symbolic", Page::Sensors)] {
            nav.insert().text(title).icon(widget::icon::from_name(icon)).data(page);
        }
        nav.activate_position(0);
        let mut app = App { core, nav, snapshot: None };
        app.set_header_title("Health Checker".into());
        let title = app.core.main_window_id().map_or_else(Task::none, |id| app.set_window_title("Health Checker".into(), id));
        (app, title)
    }

    fn nav_model(&self) -> Option<&nav_bar::Model> {
        Some(&self.nav)
    }

    fn on_nav_select(&mut self, id: nav_bar::Id) -> Task<Message> {
        self.nav.activate(id);
        Task::none()
    }

    fn header_end(&self) -> Vec<Element<'_, Message>> {
        vec![widget::button::standard("Refresh").on_press(Message::Refresh).into()]
    }

    fn subscription(&self) -> Subscription<Message> {
        Subscription::run(|| client::updates().map(|s| Message::Data(Box::new(s))))
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Data(s) => self.snapshot = *s,
            Message::Refresh => return cosmic::task::future(async { client::refresh().await; Message::Done }),
            Message::Acknowledge(id) => return cosmic::task::future(async { client::acknowledge(id).await; Message::Done }),
            Message::Done => {}
        }
        Task::none()
    }

    fn view(&self) -> Element<'_, Message> {
        let mut items: Vec<Element<'_, Message>> = vec![widget::text::title3(view::headline(self.snapshot.as_ref())).into()];
        if let Some(s) = &self.snapshot {
            items.extend(match self.page() {
                Page::Overview => overview(s),
                Page::Drives => s.drives.iter().map(drive).collect(),
                Page::Sensors => sensors(s),
            });
        } else {
            items.push(widget::text::body("Start it with: systemctl --user start cosmic-ext-healthcheckerd").into());
        }
        widget::scrollable(widget::container(settings::view_column(items).max_width(800.0)).width(Length::Fill).align_x(Alignment::Center)).into()
    }
}

fn main() -> cosmic::iced::Result {
    cosmic::app::run_single_instance::<App>(Settings::default().size(Size::new(900.0, 700.0)), Flags)
}
