//! What the panels of the bar show and change: radios, networks, sound, brightness and music.
//! All of it runs on one thread of its own, since any of it can take a while to answer.

use std::sync::Mutex;
use std::sync::mpsc::{Sender, channel};
use std::time::Duration;
use windows::Devices::Radios::*;
use windows::Media::Control::*;
use windows::Win32::Foundation::*;
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::*;
use windows::Win32::NetworkManagement::WiFi::*;
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::IO::DeviceIoControl;
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;
use windows::core::*;

#[derive(Clone, Debug, PartialEq)]
pub struct Net {
    pub name: String,
    /// 0..=3
    pub bars: u8,
    pub locked: bool,
    /// Windows has its password.
    pub known: bool,
    pub joined: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Song {
    pub title: String,
    pub artist: String,
    pub playing: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct State {
    /// `None` when there is no such radio.
    pub wifi: Option<bool>,
    pub bluetooth: Option<bool>,
    pub nets: Vec<Net>,
    pub volume: Option<f32>,
    pub muted: bool,
    pub brightness: Option<f32>,
    pub song: Option<Song>,
}

pub static STATE: Mutex<State> = Mutex::new(State {
    wifi: None,
    bluetooth: None,
    nets: Vec::new(),
    volume: None,
    muted: false,
    brightness: None,
    song: None,
});

#[derive(Clone, Debug, PartialEq)]
pub enum Order {
    /// A panel is open: keep the state fresh and report to this window.
    Watch(isize, u32),
    Rest,
    Wifi(bool),
    Bluetooth(bool),
    Join(String),
    Volume(f32),
    Mute(bool),
    Brightness(f32),
    PlayPause,
    Next,
    Previous,
}

pub fn send(o: Order) {
    static TO: Mutex<Option<Sender<Order>>> = Mutex::new(None);
    let mut to = TO.lock().unwrap();
    let to = to.get_or_insert_with(|| {
        let (tx, rx) = channel();
        std::thread::spawn(move || work(rx));
        tx
    });
    let _ = to.send(o);
}

fn work(orders: std::sync::mpsc::Receiver<Order>) {
    let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    // So that the first panel has something to show.
    refresh(0, 0, 1);
    let _ = networks(false).map(|n| STATE.lock().unwrap().nets = n);
    let mut watcher = None;
    let mut rounds = 0u32;
    loop {
        let first = match watcher {
            Some(_) => orders.recv_timeout(Duration::from_millis(1000)).ok(),
            None => match orders.recv() {
                Ok(o) => Some(o),
                Err(_) => return,
            },
        };
        let mut todo: Vec<Order> = first.into_iter().chain(orders.try_iter()).collect();
        // Of a slider's many steps only the last one matters.
        let last = |v: &[Order], i: usize| {
            let same = |a: &Order, b: &Order| std::mem::discriminant(a) == std::mem::discriminant(b);
            !v[i + 1..].iter().any(|o| same(o, &v[i]))
        };
        let keep: Vec<bool> = (0..todo.len())
            .map(|i| !matches!(todo[i], Order::Volume(_) | Order::Brightness(_)) || last(&todo, i))
            .collect();
        let mut k = keep.into_iter();
        todo.retain(|_| k.next().unwrap());
        for o in todo {
            match o {
                Order::Watch(h, msg) => {
                    watcher = Some((h, msg));
                    rounds = 0;
                }
                Order::Rest => watcher = None,
                o => {
                    let _ = carry_out(&o);
                }
            }
        }
        if let Some((h, msg)) = watcher {
            refresh(h, msg, rounds);
            rounds += 1;
        }
    }
}

/// Brings the state up to date. Looking for networks costs the most, so not every round does it.
fn refresh(h: isize, msg: u32, rounds: u32) {
    // Sound and brightness answer at once; show them before the slower ones.
    let quick = |s: &mut State| {
        (s.volume, s.muted) = sound().map_or((None, false), |s| (Some(s.0), s.1));
        s.brightness = brightness();
    };
    update(h, msg, quick);
    let radios = [RadioKind::WiFi, RadioKind::Bluetooth].map(|k| radio(k).and_then(|r| r.State()).ok());
    let song = song();
    let nets = if rounds % 4 == 0 { networks(rounds == 0).ok() } else { None };
    update(h, msg, |s| {
        [s.wifi, s.bluetooth] = radios.map(|r| r.map(|r| r == RadioState::On));
        s.song = song;
        if let Some(n) = nets {
            s.nets = n;
        }
    });
}

fn update(h: isize, msg: u32, f: impl FnOnce(&mut State)) {
    let mut now = STATE.lock().unwrap();
    let before = now.clone();
    f(&mut now);
    if *now != before && h != 0 {
        let _ = unsafe { PostMessageW(Some(HWND(h as *mut _)), msg, WPARAM(0), LPARAM(0)) };
    }
}

fn carry_out(o: &Order) -> Result<()> {
    match o {
        Order::Wifi(on) => switch(RadioKind::WiFi, *on),
        Order::Bluetooth(on) => switch(RadioKind::Bluetooth, *on),
        Order::Join(name) => join(name),
        Order::Volume(v) => unsafe {
            let e = endpoint()?;
            e.SetMasterVolumeLevelScalar(v.clamp(0.0, 1.0), std::ptr::null())?;
            e.SetMute(*v <= 0.0, std::ptr::null())
        },
        Order::Mute(m) => unsafe { endpoint()?.SetMute(*m, std::ptr::null()) },
        Order::Brightness(b) => set_brightness(*b),
        Order::PlayPause => session()?.TryTogglePlayPauseAsync()?.join().map(drop),
        Order::Next => session()?.TrySkipNextAsync()?.join().map(drop),
        Order::Previous => session()?.TrySkipPreviousAsync()?.join().map(drop),
        Order::Watch(..) | Order::Rest => Ok(()),
    }
}

fn radio(kind: RadioKind) -> Result<Radio> {
    for r in Radio::GetRadiosAsync()?.join()? {
        if r.Kind()? == kind {
            return Ok(r);
        }
    }
    Err(ERROR_NOT_FOUND.into())
}

fn switch(kind: RadioKind, on: bool) -> Result<()> {
    Radio::RequestAccessAsync()?.join()?;
    radio(kind)?.SetStateAsync(if on { RadioState::On } else { RadioState::Off })?.join().map(drop)
}

fn endpoint() -> Result<IAudioEndpointVolume> {
    unsafe {
        let all: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        all.GetDefaultAudioEndpoint(eRender, eMultimedia)?.Activate(CLSCTX_ALL, None)
    }
}

fn sound() -> Result<(f32, bool)> {
    let e = endpoint()?;
    unsafe { Ok((e.GetMasterVolumeLevelScalar()?, e.GetMute()?.as_bool())) }
}

/// Talks to the laptop's own screen. The answer is power source, then the levels on mains and battery.
fn screen(code: u32, input: Option<[u8; 3]>) -> Result<[u8; 3]> {
    unsafe {
        let access = (GENERIC_READ | GENERIC_WRITE).0;
        let share = FILE_SHARE_READ | FILE_SHARE_WRITE;
        let h = CreateFileW(w!("\\\\.\\LCD"), access, share, None, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, None)?;
        let (mut out, mut n) = ([0u8; 3], 0);
        let given = input.as_ref().map(|i| i.as_ptr().cast());
        let r = DeviceIoControl(
            h,
            code,
            given,
            if input.is_some() { 3 } else { 0 },
            Some(out.as_mut_ptr().cast()),
            3,
            Some(&mut n),
            None,
        );
        let _ = CloseHandle(h);
        r.map(|_| out)
    }
}

const QUERY_BRIGHTNESS: u32 = 0x23_0498;
const SET_BRIGHTNESS: u32 = 0x23_049c;

fn brightness() -> Option<f32> {
    let [source, mains, battery] = screen(QUERY_BRIGHTNESS, None).ok()?;
    let level = if source == 2 { battery } else { mains };
    Some(level.min(100) as f32 / 100.0)
}

fn set_brightness(b: f32) -> Result<()> {
    // Never quite dark, or one could not see to undo it.
    let level = (b * 100.0).round().clamp(3.0, 100.0) as u8;
    screen(SET_BRIGHTNESS, Some([3, level, level])).map(drop)
}

fn session() -> Result<GlobalSystemMediaTransportControlsSession> {
    GlobalSystemMediaTransportControlsSessionManager::RequestAsync()?.join()?.GetCurrentSession()
}

fn song() -> Option<Song> {
    let s = session().ok()?;
    let p = s.TryGetMediaPropertiesAsync().ok()?.join().ok()?;
    let status = s.GetPlaybackInfo().ok()?.PlaybackStatus().ok()?;
    let title = p.Title().ok()?.to_string_lossy();
    (!title.is_empty()).then(|| Song {
        title,
        artist: p.Artist().map(|a| a.to_string_lossy()).unwrap_or_default(),
        playing: status == GlobalSystemMediaTransportControlsSessionPlaybackStatus::Playing,
    })
}

/// Opens the wireless service and hands over its first adapter.
fn wlan<R>(f: impl FnOnce(HANDLE, &GUID) -> Result<R>) -> Result<R> {
    unsafe {
        let (mut version, mut h) = (0, HANDLE::default());
        WIN32_ERROR(WlanOpenHandle(2, None, &mut version, &mut h)).ok()?;
        let mut list = std::ptr::null_mut();
        let r = WIN32_ERROR(WlanEnumInterfaces(h, None, &mut list)).ok().and_then(|_| {
            let id = ((*list).dwNumberOfItems > 0).then(|| (*list).InterfaceInfo[0].InterfaceGuid);
            WlanFreeMemory(list.cast());
            f(h, &id.ok_or(Error::from(ERROR_NOT_FOUND))?)
        });
        WlanCloseHandle(h, None);
        r
    }
}

fn networks(look_again: bool) -> Result<Vec<Net>> {
    wlan(|h, id| unsafe {
        if look_again {
            // The results show up in a later round.
            WlanScan(h, id, None, None, None);
        }
        let mut list = std::ptr::null_mut();
        WIN32_ERROR(WlanGetAvailableNetworkList(h, id, 0, None, &mut list)).ok()?;
        let all = std::slice::from_raw_parts((*list).Network.as_ptr(), (*list).dwNumberOfItems as usize);
        let mut out: Vec<Net> = Vec::new();
        for n in all {
            let ssid = &n.dot11Ssid.ucSSID[..n.dot11Ssid.uSSIDLength.min(32) as usize];
            let name = String::from_utf8_lossy(ssid).into_owned();
            if name.trim().is_empty() {
                continue;
            }
            let net = Net {
                name,
                bars: (n.wlanSignalQuality * 3).div_ceil(100).clamp(1, 3) as u8,
                locked: n.bSecurityEnabled.as_bool(),
                known: n.dwFlags & WLAN_AVAILABLE_NETWORK_HAS_PROFILE != 0,
                joined: n.dwFlags & WLAN_AVAILABLE_NETWORK_CONNECTED != 0,
            };
            // A known network is listed once with its profile and once without.
            match out.iter_mut().find(|o| o.name == net.name) {
                Some(o) => {
                    o.bars = o.bars.max(net.bars);
                    o.known |= net.known;
                    o.joined |= net.joined;
                }
                None => out.push(net),
            }
        }
        WlanFreeMemory(list.cast());
        out.sort_by(|a, b| {
            (b.joined, b.known, b.bars).cmp(&(a.joined, a.known, a.bars)).then_with(|| a.name.cmp(&b.name))
        });
        Ok(out)
    })
}

/// Joins a network that Windows already knows.
fn join(name: &str) -> Result<()> {
    let profile = HSTRING::from(name);
    wlan(|h, id| unsafe {
        let p = WLAN_CONNECTION_PARAMETERS {
            wlanConnectionMode: wlan_connection_mode_profile,
            strProfile: PCWSTR(profile.as_ptr()),
            dot11BssType: dot11_BSS_type_any,
            ..Default::default()
        };
        WIN32_ERROR(WlanConnect(h, id, &p, None)).ok()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Only reads. Prints what this PC answers, without the names of networks.
    #[test]
    fn this_pc_answers_without_trouble() {
        let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        println!("sound {:?}", sound().map_err(|e| e.message()));
        println!("brightness {:?}", brightness());
        println!("wifi on {:?}", radio(RadioKind::WiFi).and_then(|r| r.State()).map_err(|e| e.message()));
        println!("bluetooth on {:?}", radio(RadioKind::Bluetooth).and_then(|r| r.State()).map_err(|e| e.message()));
        println!("song {}", song().is_some());
        let nets = networks(false);
        println!("networks {:?}", nets.as_ref().map(|n| n.len()).map_err(|e| e.message()));
        for n in nets.unwrap_or_default() {
            assert!(!n.name.is_empty() && (1..=3).contains(&n.bars));
        }
        assert!(sound().map_or(true, |s| (0.0..=1.0).contains(&s.0)));
    }

    /// Moves the sound and the brightness a little and puts them back.
    #[test]
    #[ignore = "changes the sound and brightness for a moment"]
    fn sliders_really_work() {
        let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        let (volume, muted) = sound().unwrap();
        let to = if volume > 0.5 { volume - 0.04 } else { volume + 0.04 };
        carry_out(&Order::Volume(to)).unwrap();
        let heard = sound().unwrap().0;
        carry_out(&Order::Volume(volume)).unwrap();
        carry_out(&Order::Mute(muted)).unwrap();
        let light = brightness().unwrap();
        carry_out(&Order::Brightness(light + 0.05)).unwrap();
        std::thread::sleep(Duration::from_millis(300));
        let seen = brightness().unwrap();
        carry_out(&Order::Brightness(light)).unwrap();
        std::thread::sleep(Duration::from_millis(300));
        let after = (sound().unwrap(), brightness().unwrap());
        println!("sound {volume} -> {heard} -> {:?}; brightness {light} -> {seen} -> {}", after.0, after.1);
        assert!((heard - to).abs() < 0.01 && (seen - light - 0.05).abs() < 0.02);
        assert!((after.0.0 - volume).abs() < 0.01 && after.0.1 == muted && (after.1 - light).abs() < 0.02);
    }
}
