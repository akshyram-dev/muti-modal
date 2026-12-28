# Stations, recordings and offline operation

- [Viewing stations](#viewing-stations)
- [Recording](#recording)
- [Playback](#playback)
- [Export](#export)
- [How closely video and ship data match](#how-closely-video-and-ship-data-match)
- [Offline](#offline)

## Viewing stations

A station is a page of its own that fills the screen with one camera and its [ship data](ship-data.md): one for the
Bridge, one for the Landing Safety Officer (LSO), and as many more as you need. All can be watched at the same time.

```toml
[[station]]
name = "bridge"                 # http(s)://<server>/station/bridge
title = "Bridge"                # cameras left out: all of them

[[station]]
name = "lso"
title = "Landing Safety Officer"
cameras = ["HELIDECK", "STERN"] # the first one shows at start
```

- Buttons at the foot choose the camera. Each station chooses for itself and remembers it.
- After 2 s without a picture, a red bar says **NO PICTURE** and when the shown one is from.
- Give each station its own account with the viewer role.

**The picture is a few frames a second**: at most 4, and no more than `fps`. In the bench test it was about 0.3 s old.
It is for awareness. It is not a flight-deck aid, and must not be used to judge a landing or a closing distance.

## Recording

Off unless you add it:

```toml
[recording]
dir = "recordings"          # next to site.toml; put it on a disk with room
cameras = ["HELIDECK"]      # default: all
segment_seconds = 60
days = 7                    # then deleted
max_gb = 500                # the oldest goes first
```

The camera's own stream is stored as it comes, at its full quality, with nothing re-encoded. It must be H.264 or H.265;
use H.264 if you want to play it in any browser. At 4 Mbit/s a camera takes about 43 GB a day.

Every accepted reading is stored next to it (`ibs-data`), with its arrival time.

Segments listed in `pins.json` in that folder are never deleted, nor is the ship data from their time on:
`[{"camera": "HELIDECK", "from": 1799044200000, "to": 1799044260000, "note": "hard landing"}]` (ms since 1970).

## Playback

**Recordings** in the console: choose a camera and a day, click the day's bar or type a time. The cards show what they
showed live at each frame, NO DATA included. A segment can be watched once it is finished, up to `segment_seconds`
after it happened. The camera's zoom, preset and IR mode are not recorded.

Operators and above can watch. Recordings show people as filmed.

## Export

Choose From and To, then Export. The zip holds:

| file | |
|---|---|
| `play.html` | plays the video with the cards in step; opens in Chrome or Edge from a folder, with no network |
| `video/000.mp4`, ... | the whole recorded segments that touch the time, not re-encoded |
| `video/000.srt`, ... | the readings as subtitles, for players such as VLC |
| `ship-data.csv` | every reading with its arrival time |
| `manifest.json` | times, who exported, and the SHA-256 of every file |

- **People are not blurred**, unlike in exported [evidence clips](evidence-clips.md).
- Each export is written to the evidence log with the name, the times and the zip's SHA-256.
- The numbers are not burned into the picture: another player shows only the subtitles.
- At most 1 GB at a time. Times are the site's clock, on one day.

## How closely video and ship data match

Both are timed by the server's clock on arrival. The recorder names a file up to a few seconds late, by the distance
between the camera's keyframes; playback corrects this from the video's own time stamps. In the bench test, with a
camera that filmed a clock, each frame's time was 53 to 55 ms after it was filmed (network and encoding), and its
readings within 0.1 s.

- `video_delay_ms` ([Ship data](ship-data.md#matching-readings-to-frames)) allows for your camera's delay in playback too.
- **TIME APPROXIMATE** on the picture: the camera connected and dropped within one segment, so its start cannot be
  worked out, and can be wrong by a few seconds.
- Keep the server's clock steady. If it is set by hand during recording, video and readings around that moment are
  timed by both clocks.

## Offline

Everything runs on the ship's network. The console loads nothing from the internet (a test fails if a page ever
does), and the server connects only to what site.toml names: cameras, sensors, and vesdb or MQTT if you use them.

For a server without internet, install it with its dependencies beforehand, and set its clock from the ship's time
server or GPS.
