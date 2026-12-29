# Ship data over the video

On a vessel, the console can show the ship's own readings over each camera: GPS date and time, roll and pitch,
yaw and heave, wind on deck, heading and speed, and air pressure and temperature. They come from the ship's
sensors as **NMEA 0183** sentences, over UDP, TCP or a serial line.

![Ship data on the Live page](img/23-ship-data.jpg)

*Simulated sensors and synthetic video. The smoke tiles are false detections of the under-trained test model.*

VisionGuard360 only **reads** the sensors. The readings are information for people: no rule uses them.

- [What is shown](#what-is-shown)
- [Header bar and camera status](#header-bar-and-camera-status)
- [NO DATA](#no-data)
- [Connecting the sensors](#connecting-the-sensors)
- [Choosing what is shown](#choosing-what-is-shown)
- [Matching readings to frames](#matching-readings-to-frames)
- [Evidence clips](#evidence-clips)
- [Trying it without a ship](#trying-it-without-a-ship)
- [Commissioning checks](#commissioning-checks)

## What is shown

| card | sentences read | shown as |
|---|---|---|
| A Date & GPS time | ZDA, RMC; position: RMC, GGA, GLL | date (day-month-year), time on the site's clock, latitude and longitude |
| B Roll & pitch | XDR (`ROLL`, `PTCH` or `PITCH`), `$PASHR` or TSS1 | degrees; + is starboard down, bow up |
| C Yaw & heave | XDR (`YAW`, `HEAV` or `HEAVE`), `$PASHR`; heave: TSS1 | 0 to 360 degrees, or signed; metres, + is up |
| D Wind on deck | MWV with `R`, and HDT for its compass direction | knots; where it comes from, `128° (SE)` |
| (or True wind) | MWD | knots; where it comes from |
| E Ship's heading & speed | HDT, THS or `$PASHR`; VTG, RMC | degrees true; knots over ground |
| (or Water speed) | VBW, VHW | knots through the water |
| F Pressure & temperature | MDA, or XDR (`BARO`; `AIRT` or `TEMPAIR`) | hPa; °C |

**Wind on deck** is the wind people feel: the real wind and the ship's own movement together. The sensor gives its
angle from the bow; the card turns that by the ship's heading into a compass direction. Without a fresh heading the
direction reads NO DATA and the speed stays. Set `wind_dir = "bow"` for the angle from the bow, `086° STBD`.

Set `speed = "water"` to show the speed log's speed through the water. Both speeds are in `GET /api/ship` and the clip
manifests either way.

A THS heading is read only with status `A` (measured), not when estimated, typed in or simulated.
Other sentences on the same link are ignored.

**`$PASHR`** is the attitude sentence of many motion sensors (NovAtel, Applanix, Trimble). It is read in this form:

`$PASHR,time,heading,T,roll,pitch,heave,roll accuracy,pitch accuracy,heading accuracy,GNSS quality,INS status`

- The INS status may be left out. When it is 0 (not aligned), nothing is read.
- When the GNSS quality is 0 (no fix) or `T` is missing, the heading is not read; roll, pitch and heave still are.
- Its heading is also shown as yaw, unless `yaw = "signed"`.
- **If the ship also has a gyrocompass, name it in `[ship.only]`** (`heading = "HEHDT"`), or the heading jumps
  between the two.
- Ashtech's older `$PASHR,ATT`, `AT2` and `POS` sentences are ignored: they use another order.

**TSS1** is a motion record many motion sensors send: `:XXAAAASMHHHHQMRRRRSMPPPP`. Set `tss1 = true` under `[ship]`
to read it.

- It gives roll, pitch and heave, but no yaw.
- **It has no checksum.** Every character must be of its kind and every value possible, but a digit changed into
  another digit still gets through: 1.6 % of records with one damaged character in the bench test (MCC 0.98, against
  0.9999 for NMEA sentences). If the sensor can send a sentence with a checksum, use that instead.
- While the sensor settles (a lower case status letter), nothing is read.
- TSS1 defines roll as + port up, which is the same as + starboard down here. Some sensors differ: use `flip`.

Other makers' own sentences are not read. Set the sensor to send XDR.

A camera with ship data takes the whole row on the Live page, and the button at its corner shows it full screen. On
a phone or a small window the cards become a strip along the foot of the picture. **Live → Ship data → show over the
video** hides or shows them in this browser: hide them when you need to see what they cover.

## Header bar and camera status

`[camera.overlay]`, under the camera in site.toml, adds a header bar with the camera's names. With `status = true` it
also adds the camera's zoom, preset and IR mode along the foot:

```toml
[[camera]]
name = "BOW"
url = "rtsp://10.0.0.21/stream1"
onvif_snapshot = "http://10.0.0.21/onvif/device_service"
user = "viewer"
password_file = "secrets/bow"

[camera.overlay]
maker = "Honeywell"                 # shown as plain text
model = "HEIPTZ-2201W-IR"
label = "CAM-01 - Fo'c'sle Deck"    # default: the camera's name
status = true                       # needs onvif or onvif_snapshot
optical_zoom = 30.0                 # the lens, from its data sheet
```

- The status is read from the camera over ONVIF every 2 s, and **only read**: nothing here can move the camera or
  change a setting. What the camera does not report, or has not reported for 10 s, reads NO DATA.
- **Zoom** is worked out from the camera's 0 to 1 zoom position, taking it as even over the lens's range. Cameras
  differ, so compare it with the camera's own display. Without `optical_zoom` it is a percentage.
- **Preset** is the one whose position the camera is at, or NONE between presets.
- **IR mode** follows the IR-cut filter: filter in place is OFF, moved away is ON, AUTO when the camera decides.

## NO DATA

A reading is shown only while it is fresh: up to 1 s for roll, pitch, yaw, heave and heading, and 3 s for the
rest. After that the card says **NO DATA**: an old number that looks live is worse than none. (A
[site signal](site-signals.md#fail-safe) does the opposite and counts as energised when stale, because it arms
zones.)

These sentences are thrown away and counted as rejected:

- a checksum that does not match;
- a value outside what is possible (a heading of 361°);
- a unit that is not understood (roll in radians).

A value its sensor flags as not valid is not shown either. If the picture itself stops for 5 s, it says
**NO NEW FRAME**: its readings belong to the picture still shown.

## Connecting the sensors

One `[[nmea]]` per link in site.toml. Several sensors may share a link:

```toml
# a multiplexer, or a voyage data network, that sends UDP
[[nmea]]
name = "bridge"
source = "udp"
listen = "0.0.0.0:10110"
# multicast = "239.192.0.1"       # also join this group (IEC 61162-450 datagrams are understood)
allow = ["192.168.20.5"]          # accept only these senders; anyone on the network can send UDP

# the ship's integrated bridge system (IBS), on a network port of this computer kept for it
[[nmea]]
name = "ibs"
source = "udp"
listen = "0.0.0.0:60001"          # port and group: from the IBS maker's list
multicast = "239.192.0.1"
interface = "eth1"                # listen on this network port only (its name in `ip link`)
allow = ["192.168.30.5"]          # the IBS sender

# a serial-to-Ethernet server
[[nmea]]
name = "weather"
source = "tcp"
host = "192.168.20.9:4001"

# a sensor on an RS-422 adapter (8 data bits, no parity, 1 stop bit)
[[nmea]]
name = "gyro"
source = "serial"
device = "/dev/ttyUSB0"
baud = 4800                       # 38400 for high-speed sensors
```

**A serial-to-Ethernet gateway with one sensor to a port** (set each port to TCP server mode) is one `[[nmea]]` per
port. Where two sensors send the same value, `take` says what each link is for:

```toml
[[nmea]]
name = "fog"                      # fibre-optic gyro: TSS1 and THS
source = "tcp"
host = "192.168.20.9:4002"
take = ["roll", "pitch", "heave", "yaw"]

[[nmea]]
name = "gyro"                     # the ship's gyrocompass: HDT or THS
source = "tcp"
host = "192.168.20.9:4004"
take = ["heading"]

[ship]
tss1 = true
speed = "water"
```

- With `yaw` and not `heading` in `take`, the link's heading is shown as yaw (unless `yaw = "signed"`).
- If a sensor falls silent, its values read NO DATA. Another sensor's never take their place.

**An IBS over Ethernet (IEC 61162-450)** sends its sentences to one or more multicast groups. Give one `[[nmea]]`
per group, each with its own port. Binary messages, such as NMEA 2000 over Ethernet, are not read.

- **Set `interface`** when the computer has more than one network port. Without it, the operating system chooses the
  port that asks for the group. It can choose the wrong one, and then nothing arrives. It needs Linux 5.7 or later.
- VisionGuard360 sends no data on this link, but the operating system does announce the group to the switch (IGMP).
  On a one-way link that announcement cannot arrive, so the sending side must be set to always send the group.
- Do not join the IBS network and the camera network. Connect in the way the IBS maker approves.
- If `sudo tcpdump -i eth1 udp` shows the data and the link does not, check the firewall, and Linux's reverse-path
  filter (`rp_filter`), which drops senders outside the port's own address range.

A link that fails is tried again on its own. **Live → Ship data** lists each link with its last sentence, its
counts, and what is wrong with it; hover over a link for the last rejected sentence.

## Choosing what is shown

`[ship]` is optional. Without it, every camera of the site shows ship data.

```toml
[ship]
cameras = ["BOW", "CRANE-DECK"]   # default: all
wind = "relative"                 # as felt on deck; or "true"
wind_dir = "compass"              # or "bow": the angle from the bow
yaw = "compass"                   # 0 to 360; or "signed"
speed = "ground"                  # from the GNSS receiver; or "water", from the speed log
tss1 = false                      # read TSS1 motion records, which have no checksum
utc_offset = "+05:30"             # the clock on the video (default UTC); it does not follow summer time
time_label = "IST"                # its name
max_age_s = 3.0                   # oldest reading shown
motion_max_age_s = 1.0            # the same for roll, pitch, yaw, heave and heading
video_delay_ms = 0                # see "Matching readings to frames"
flip = ["roll"]                   # a sensor whose sign is the other way round

[ship.only]                       # take a value from one sentence, where several sensors send it
heading = "HEHDT"                 # the gyrocompass, not the GPS compass (GPHDT)

[ship.xdr]                        # the transducer names your sensor uses
"ROLL#MRU1" = "roll"
```

**If two sensors send the same value, name one in `[ship.only]`,** or use `take` on their links when both send the
same sentence. Otherwise the newest is shown, and the number
jumps between them.

## Matching readings to frames

Every sentence is stamped when its last byte arrives. A frame shows, for each value, the newest reading that had
arrived when the server took the frame. It never shows a later one. GPS time is carried forward from its last
sentence to the frame.

Frames reach the server late: the camera encodes them and the network carries them. Measure that delay and set
`video_delay_ms`, and the frame gets the readings from when it was *filmed*. To measure it, point the camera at a
clock that shows seconds and compare it with the server's clock when the frame appears. Left at 0, the readings
are newer than the picture by that delay. For roll on a lively ship, half a second can be a couple of degrees.

The choice of reading is proved in `proofs/ShipData.lean`: a shown reading was received, had arrived by the
frame's time, is the newest such reading and is not too old. The same file proves that changing any one character
of a sentence changes its checksum. Several changes can cancel out, which is rare: the bench test takes no
reading from 99.99 % of sentences with 1 to 4 damaged characters (MCC 0.9999).

## Evidence clips

- Every frame in a [clip's](evidence-clips.md) `manifest.json` carries the readings it showed, sealed with the clip.
- The exported clip's `play.html` prints them under each frame.
- The pictures themselves are never drawn on.
- The alert's evidence record carries the readings of the alert frame.

## Trying it without a ship

`nmea-sim` sends simulated sensors over UDP:

```bash
cargo run -p vg360-nmea --bin nmea-sim -- 127.0.0.1:10110 --damage 0.03 --no-wind 20:32
```

To play a serial-to-Ethernet gateway instead, with one sensor on each of six TCP ports (4001 to 4006):

```bash
cargo run -p vg360-nmea --bin nmea-sim -- --gateway 127.0.0.1:4001
```

The first command damages 3 % of the sentences, and unplugs the wind sensor from 20 to 32 s into every minute. The numbers are made
up: never leave it running against a console that people work with.

## Commissioning checks

1. Compare every value with the bridge's own display.
2. Check the signs of roll, pitch and heave against the sensor's manual or a known movement. Makers differ.
3. Unplug each sensor in turn: its readings must turn to **NO DATA**.
4. Measure the video delay of one camera of each kind, and set `video_delay_ms`.
