# phone-cctv

Turn old Android phones into a **multi-camera CCTV system that records when new foreground appears**, written in Rust.

- Live view of every camera in any browser (laptop, or your phone on the same Wi-Fi)
- New foreground detection against an adapting scene background, with recording that starts **3 seconds before** an object appears
- Per-camera **REC ON/OFF** toggle in the dashboard; cameras start with recording OFF, while live view remains available
- Recordings saved as normal `.avi` videos (they play in VLC or Windows Media Player)
- Old recordings deleted automatically when the disk limit is reached
- Optional Telegram photo alert sent to your phone
- Password-protected dashboard
- Cameras reconnect on their own if Wi-Fi drops

## 1. Test it without a phone (Windows PowerShell)

```powershell
cd phone-cctv
cargo build --release

# Window 1: start the fake camera
cargo run --release --bin fakecam -- 8081

# Window 2: first run creates cctv.conf; second run starts the system
cargo run --release --bin phone-cctv
cargo run --release --bin phone-cctv
```

Open **http://127.0.0.1:8000** (login `admin` / `changeme`). A box periodically appears
in the fake camera, and a recording appears in the list.

Stop with **Ctrl+C**. Ctrl+C closes any recording that's still open.

## 2. Use real phones

1. On each phone, install **IP Webcam**, then tap **Start server**. Note the IP address shown (e.g. `192.168.1.7:8080`).
2. Phone and laptop must be on the **same Wi-Fi**.
3. Edit `cctv.conf`:
   ```
   password = choose-a-strong-one
   camera = door http://192.168.1.7:8080/video
   camera = shop http://192.168.1.8:8080/video
   ```
   Remove or comment out the `camera = test ...` line.
4. Run `cargo run --release --bin phone-cctv`

**Watch from your phone:** find the laptop's IP with `ipconfig` (look for "IPv4 Address"),
then open `http://<laptop-ip>:8000` on the phone. When Windows Firewall asks, allow access on **Private networks**.

## 3. Telegram alerts (optional)

1. In Telegram, message **@BotFather**, send `/newbot`, and copy the **token**.
2. Send any message to your new bot.
3. Open `https://api.telegram.org/bot<TOKEN>/getUpdates` in a browser and find `"chat":{"id":123456789`.
4. Put both in `cctv.conf`:
   ```
   telegram_token = 123456:ABC...
   telegram_chat_id = 123456789
   ```

## 4. Tuning foreground detection

The detector looks for a region that differs from the slowly adapting camera background.
It does not identify object classes (such as people, cars, dogs, or birds); object
movement, objects leaving the scene, camera movement, and lighting changes or shadows
can also appear as foreground.

| Problem | Fix |
|---|---|
| False triggers from light flicker or shadows | Increase `pixel_threshold` (e.g. 35) or `motion_percent` (e.g. 3) |
| Small objects are missed | Decrease `motion_percent` (e.g. 0.8) |
| Single-frame glitches trigger recordings | Increase `motion_frames` (e.g. 3) |

## 5. Code map (what to read, in order)

| File | What it teaches |
|---|---|
| `src/main.rs` | Thread layout, channels, clean shutdown |
| `src/capture.rs` | Network streams, framing bytes into JPEGs, reconnect + exponential backoff |
| `src/state.rs` | Sharing data between threads: atomics, Mutex, **Condvar** |
| `src/motion.rs` | Image processing, JPEG DCT downscaling, background-based foreground detection |
| `src/recorder.rs` | **Ring buffer** (pre-motion), state machine |
| `src/avi.rs` | A **binary file format** written by hand (RIFF/AVI), seeking back to patch headers |
| `src/web.rs` | An **HTTP server on raw TCP**, Basic auth, path-traversal protection |
| `src/alert.rs` | Building a multipart HTTP upload by hand |
| `src/janitor.rs` | Disk management for 24/7 systems |
| `src/bin/fakecam.rs` | A test tool that imitates the hardware |

Run the unit tests with `cargo test`.

## Privacy and law

Put up a visible "CCTV in operation" sign. Don't record private places (washrooms,
changing rooms) or neighbours' property. Keep the password set. The stream is not
encrypted, so use it only on networks you trust.
