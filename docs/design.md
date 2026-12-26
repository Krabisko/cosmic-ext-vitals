# cosmic-ext-healthchecker: design (2026-12-26)

A COSMIC app and panel applet that give a plain verdict (OK, Attention, Critical, Unknown)
for drives and the rest of the PC. No root, never wakes a sleeping disk, never alarms on a
bogus sensor.

## Approaches

| Approach | Trade-off | Decision |
|---|---|---|
| App only | Smallest, but silent while closed | no |
| User daemon + app + applet | Alerts and state while closed, no root | **chosen** |
| Root helper running smartctl | Full logs and raw values, much larger attack surface | no |

UDisks2 is already the privileged component and serves SMART data unprivileged.

## Parts

| Crate | Role |
|---|---|
| `health-core` | model, rules, collectors, D-Bus client, view helpers (no libcosmic) |
| `healthd` | user service: polls, keeps baselines and acknowledgements, notifies |
| `health-app` | overview, drives, sensors |
| `health-applet` | status icon and popup; only talks to the daemon |

## Rules

- SMART counters get a baseline on first sight and alert on increase. The pass flag alone is
  not trusted.
- Acknowledged findings stop counting towards the icon until they get worse.
- A failed last self-test is critical. A drive whose report cannot be read is Unknown.
- NVMe: critical warning, spare below threshold, growing media errors, critical temperature.
- ATA: failing flag, pre-fail attribute at threshold, growing 5/187/197/198.
- Temperatures (defaults, not vendor limits): HDD 50/60 C, SATA SSD 70/80 C. CPU within 5 C
  of its critical value for three samples.
- hwmon values only raise a verdict for `coretemp` and `k10temp`. Everything else is shown only.
- Drive temperature comes only from UDisks `SmartTemperature`, not from attribute names.
- A rotating disk is refreshed only when its data is over an hour old and its power state is
  active (0xFF) or idle (0x80). Otherwise the data age is shown.

## Second opinions

The planner agent and Antigravity agreed on the structure. They differed on HDD temperature
limits (55/65 vs 50/55; chosen 50/60) and SSD wear warning (90 % vs 80 %; chosen 90 %).

## Not in the first version

Trend history, self-tests, settings pages, kernel journal patterns, GPU, btrfs, mdraid, ZFS,
ECC, PCIe errors, firmware updates, data-written estimate for ATA drives.
