# cosmic-ext-vitals

![Vitals showing drive and system health](docs/showcase.webp)

[Watch the full video](../../releases/latest)

Drive and system health for the COSMIC desktop: an app, a panel applet and a small user service.
It reads SMART data through UDisks2, so nothing runs as root, and it leaves sleeping disks alone.

It watches NVMe, SATA SSD and hard disk SMART data, filesystem space and ext4 errors, memory
pressure and out-of-memory kills, CPU temperature and throttling, failed systemd services and
battery wear. Other hwmon sensors are shown but never raise an alarm.

## Install


Needs Rust, a C compiler, `pkg-config`, the wayland and libxkbcommon development files, and `udisks2`.

```sh
git clone https://github.com/Krabisko/cosmic-ext-vitals.git
cd cosmic-ext-vitals
./install.sh            # build and install into ~/.local, start the service
./install.sh --remove   # take it away again
```

Then add the applet under Settings, Desktop, Panel, Applets.

## Layout

| Path | What |
|---|---|
| `crates/health-core` | rules, collectors, D-Bus client |
| `crates/healthd` | user service and notifications |
| `crates/health-app` | the window |
| `crates/health-applet` | the panel applet |

Design and the list of things left for later: [docs/design.md](docs/design.md).

## License

MIT, see [LICENSE](LICENSE). COSMIC belongs to System76; this project is not connected with them.
