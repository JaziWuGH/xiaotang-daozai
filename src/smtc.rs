//! 系统媒体会话（SMTC）读取：Windows 10/11 的“正在播放”。
//! 与原工具使用同一套 API（GlobalSystemMediaTransportControlsSessionManager）。

#[path="apple_music.rs"]
mod apple_music;
#[cfg(windows)]
#[path="netease_timeline.rs"]
mod netease_timeline;
#[cfg(windows)]
#[path="netease_playback.rs"]
mod netease_playback;
#[cfg(windows)]
#[path="bodian.rs"]
pub(crate) mod bodian;
#[cfg(windows)]
#[path="kuwo.rs"]
pub(crate) mod kuwo;
#[cfg(windows)]
#[path="kugou_metadata.rs"]
mod kugou_metadata;
#[cfg(windows)]
#[path="kugou_control.rs"]
mod kugou_control;
#[cfg(windows)]
#[path="player_seek.rs"]
mod player_seek;
#[cfg(windows)]
#[path="qqmusic_playmode.rs"]
mod qqmusic_playmode;
#[path="player_process.rs"]
pub(crate) mod player_process;
#[cfg(windows)]
#[path="music_log.rs"]
pub(crate) mod music_log;
#[cfg(windows)]
#[path="music_compat.rs"]
pub(crate) mod music_compat;

#[cfg(windows)]
#[path="music_gaps.rs"]
mod music_gaps;

#[cfg(windows)]
#[path="cover_search.rs"]
mod cover_search;

use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MediaKind {
    Music,
    Video,
    #[default]
    Unknown,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum PlayMode {
    #[default]
    Unknown,
    Random,
    Order,
    Heart,
    Cycle,
    OneCycle,
}

impl PlayMode {
    pub fn label(self) -> &'static str {
        match self {
            PlayMode::Unknown => "播放模式",
            PlayMode::Random => "随机播放",
            PlayMode::Order => "顺序播放",
            PlayMode::Heart => "心动模式",
            PlayMode::Cycle => "列表循环",
            PlayMode::OneCycle => "单曲循环",
        }
    }
    fn from_u8(value: u8) -> Self {
        match value {
            1 => PlayMode::Random,
            2 => PlayMode::Order,
            3 => PlayMode::Heart,
            4 => PlayMode::Cycle,
            5 => PlayMode::OneCycle,
            _ => PlayMode::Unknown,
        }
    }
}

/// 最近一次读到的播放模式（网易云）；QQ 音乐另有一份独立状态，见 qqmusic_playmode。
static PLAY_MODE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);
/// 当前来源的播放模式实现：0=无、1=网易云、2=QQ 音乐。轮询线程写入，Cmd 分发时读取。
static MODE_BACKEND: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);
static MODE_ERROR: Mutex<Option<String>> = Mutex::new(None);
/// 界面侧已知的总时长（毫秒），给「按秒定位」在日志还没读到元数据时兜底。
static KNOWN_DURATION_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub fn play_mode() -> PlayMode {
    PlayMode::from_u8(PLAY_MODE.load(std::sync::atomic::Ordering::Relaxed))
}

pub fn set_play_mode(mode: PlayMode) {
    PLAY_MODE.store(mode as u8, std::sync::atomic::Ordering::Relaxed);
}

pub fn set_mode_error(message: impl Into<String>) {
    if let Ok(mut slot) = MODE_ERROR.lock() {
        *slot = Some(message.into());
    }
}

/// 取走一次待提示的模式切换错误，避免重复弹提示。
pub fn take_mode_error() -> Option<String> {
    MODE_ERROR.lock().ok().and_then(|mut slot| slot.take())
}

#[derive(Clone, Debug, Default)]
pub struct NowPlaying {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub source: String,
    pub song_id: Option<u64>,
    pub playing: bool,
    pub position: f64,
    /// 播放位置的采样时刻，避免封面读取和线程交接消耗歌词提前量。
    pub sampled_at: Option<std::time::Instant>,
    /// 播放事件的 UTC 毫秒，用于比较系统会话与本机日志的新旧。
    pub event_time_ms: Option<u64>,
    pub duration: f64,
    pub artwork: Option<Arc<eframe::egui::ColorImage>>,
    pub playback_type: MediaKind,
    /// 播放模式；只有能读到的客户端（网易云、QQ 音乐）才不是 Unknown。
    pub play_mode: PlayMode,
    /// 当前播放器在 Windows 音量混合器中的音量与静音状态。
    pub volume: Option<(u32,bool)>,
}

impl NowPlaying {
    pub fn kind(&self)->MediaKind {
        if self.title.trim().is_empty(){return MediaKind::Unknown;}
        if self.playback_type==MediaKind::Video {return MediaKind::Video;}
        // 部分浏览器把所有媒体都上报为音乐，补充识别明确的视频页面标题。
        let title=self.title.trim().to_lowercase();
        if [" - 抖音"," - youtube","_哔哩哔哩_bilibili"," - 哔哩哔哩"].iter().any(|suffix|title.ends_with(suffix)) {
            return MediaKind::Video;
        }
        let source=self.source.to_lowercase();
        if (matches!(source.as_str(),"kugou"|"kugou.exe"|"cloudmusic.exe"|"汽水音乐"|"sodamusic.exe"|"spotify"|"spotify.exe"|"kwmusic.exe"|"bodian_pc.exe"|"billypro.exe"|"billypro") || is_qqmusic(&source) || apple_music::is_source(&source)) && self.playback_type==MediaKind::Music{return MediaKind::Music;}
        // WebView2 桌面播放器可能只提供歌名和歌手，保留 Edge 网页原有的专辑检查。
        let webview_music=matches!(source.as_str(),"msedgewebview2.exe"|"msedgewebview2")
            && self.playback_type==MediaKind::Music && self.album.trim().is_empty();
        if !webview_music && ["chrome","msedge","firefox","brave","opera"].iter().any(|name|source.contains(name)) {
            let album=self.album.trim().to_lowercase();
            if ["youtube","bilibili","抖音","哔哩哔哩"].contains(&album.as_str()){return MediaKind::Video;}
            // 视频作者也可能被放进 Artist；浏览器缺少专辑信息时不自动认作歌曲。
            if album.is_empty(){return MediaKind::Unknown;}
        }
        if self.artist.trim().is_empty(){MediaKind::Unknown}else{MediaKind::Music}
    }

    pub fn is_music(&self)->bool {self.kind()==MediaKind::Music}

    /// 浏览器只提供标题时可单独显示播放控件，不把标题当成歌曲搜索。
    pub(crate) fn browser_audio(&self)->bool {
        self.playback_type==MediaKind::Music && !self.title.trim().is_empty() && self.browser_source()
    }

    pub(crate) fn browser_source(&self)->bool {
        let source=self.source.to_ascii_lowercase();
        matches!(source.strip_suffix(".exe").unwrap_or(&source),
            "msedge"|"chrome"|"firefox"|"mozilla.firefox"|"brave"|"opera"|"operastable"|"vivaldi")
    }
}

type ArtworkRequest=(String,Box<dyn FnOnce()->Option<Vec<u8>>+Send>);
struct ArtworkWorker {
    requests:std::sync::mpsc::Sender<ArtworkRequest>,
    results:std::sync::mpsc::Receiver<(String,Option<Vec<u8>>)>,
}
impl ArtworkWorker {
    fn start()->Option<Self>{
        let (requests,rx)=std::sync::mpsc::channel::<ArtworkRequest>();
        let (tx,results)=std::sync::mpsc::channel();
        crate::resources::ARTWORK.spawn(move||{
            let _apartment=init_winrt();
            while let Ok((key,load))=rx.recv(){if tx.send((key,load())).is_err(){break;}}
        })?;
        Some(Self{requests,results})
    }
}

#[cfg(windows)]
struct SystemSample {
    media:NowPlaying,
    // 播放器原始位置，与已经按事件时刻外推过的 media.position 分开。
    raw_position:Option<f64>,
}

#[cfg(windows)]
impl SystemSample {
    fn restore_any_listen_track(&mut self,previous:&Self)->bool {
        let (m,p)=(&mut self.media,&previous.media);
        if m.source!=p.source || m.album!=p.album || m.playback_type==MediaKind::Video || p.playback_type==MediaKind::Video
            || (m.duration>0.0 && p.duration>0.0 && (m.duration-p.duration).abs()>1.0) {return false;}
        // Any Listen 开启媒体会话歌词后，标题逐行变化，曲目和歌手移到艺术家字段。
        let joined=|a:&str,b:&str|m.artist.strip_prefix(a).and_then(|s|s.strip_prefix(" - "))==Some(b);
        if !p.artist.is_empty() && (joined(&p.title,&p.artist) || joined(&p.artist,&p.title)) {
            m.title.clone_from(&p.title);
            m.artist.clone_from(&p.artist);
            return true;
        }
        // 中途接入时，仅在同一条有效时间线内观察到换行后识别默认的“曲目 - 歌手”格式。
        if !m.playing || !p.playing || m.title==p.title || m.artist!=p.artist || m.duration<=0.0 || m.duration!=p.duration
            || m.event_time_ms.is_none() || m.event_time_ms!=p.event_time_ms
            || !self.raw_position.is_some_and(|s|(0.0..=m.duration).contains(&s)) || self.raw_position!=previous.raw_position {return false;}
        let Some((title,artist))=m.artist.split_once(" - ") else{return false;};
        if title.trim().is_empty() || artist.trim().is_empty() || artist.contains(" - "){return false;}
        m.title=title.to_owned();
        m.artist=artist.to_owned();
        true
    }

    fn continue_timeline(&mut self,previous:&Self) {
        let (m,p)=(&mut self.media,&previous.media);
        let (Some(raw),Some(old),Some(now),Some(at))=(self.raw_position,previous.raw_position,m.sampled_at,p.sampled_at) else{return;};
        if m.event_time_ms.is_none() || m.event_time_ms!=p.event_time_ms || m.source!=p.source
            || m.title!=p.title || m.artist!=p.artist || m.album!=p.album || m.duration!=p.duration
            || m.playback_type!=p.playback_type || !m.is_music() {return;}
        // 有些播放器暂停、续播时只更新状态。按上一段的状态计时，不把暂停时长算进歌词。
        m.position=if raw!=old {raw} else if p.playing {p.position+now.saturating_duration_since(at).as_secs_f64()} else {p.position};
        if m.duration>0.0 {m.position=m.position.min(m.duration);}
    }
}

#[cfg(windows)]
fn is_any_listen(source:&str)->bool {
    ["cn.toside.anylisten.desktop","any-listen.exe","any-listen","Any Listen"].iter().any(|id|source.eq_ignore_ascii_case(id))
}

#[derive(Default)]
struct ArtworkCache {
    browser_audio: bool,
    #[cfg(windows)]
    kugou:kugou_metadata::Cache,
    #[cfg(windows)]
    kugou_timeline:KugouTimeline,
    #[cfg(windows)]
    system:Option<(SystemSample,std::time::Instant)>,
    #[cfg(windows)]
    manager:Option<windows::Media::Control::GlobalSystemMediaTransportControlsSessionManager>,
    /// 系统事件通知与当前登记状态。
    #[cfg(windows)]
    events:Option<MediaEvents>,
    key: String,
    bytes: Vec<u8>,
    image: Option<Arc<eframe::egui::ColorImage>>,
    worker: Option<ArtworkWorker>,
    pending: bool,
    next_poll: Option<std::time::Instant>,
    /// 连续读到同一张封面的次数；稳定后放慢复查，每次复查都要向播放器发 3 个系统请求并读出整张图。
    unchanged: u8,
}

impl ArtworkCache {
    #[cfg(windows)]
    fn prepare_track(&mut self,sample:&mut SystemSample)->(String,Option<String>) {
        let any_artist=is_any_listen(&sample.media.source).then(||sample.media.artist.clone());
        let same=any_artist.is_some() && self.system.as_ref().is_some_and(|(previous,_)|sample.restore_any_listen_track(previous));
        let m=&sample.media;
        let key=format!("{}|{}|{}|{}",m.source,m.title,m.artist,m.album);
        // 中途识别出曲名时沿用已加载的同曲封面，旧键下尚未完成的请求仍会被丢弃。
        if same && self.key!=key {self.key.clone_from(&key);}
        (key,any_artist)
    }

    fn clear(&mut self,keep_manager:bool){
        let worker=self.worker.take();let pending=self.pending;
        #[cfg(windows)] let (manager,events)=if keep_manager{(self.manager.take(),self.events.take())}else{(None,None)};
        #[cfg(not(windows))] let _=keep_manager;
        *self=Self{worker,pending,..Default::default()};
        #[cfg(windows)] {self.manager=manager;self.events=events;}
    }
    #[cfg(windows)]
    fn system_result(&mut self,result:Result<Option<SystemSample>,()>,now:std::time::Instant)->Option<NowPlaying>{
        match result {
            Ok(Some(mut sample))=>{
                if let Some((previous,_))=&self.system {sample.continue_timeline(previous);}
                let media=sample.media.clone();
                self.system=Some((sample,now));
                Some(media)
            }
            Ok(None)=>{self.system=None;None}
            Err(())=>self.system.as_ref().filter(|(_,at)|now.duration_since(*at)<=Duration::from_secs(2)).map(|(sample,_)|sample.media.clone()),
        }
    }
    fn poll(&mut self,key:String,load:impl FnOnce()->Option<Vec<u8>>+Send+'static)->Option<Arc<eframe::egui::ColorImage>> {
        self.poll_at(key,load,std::time::Instant::now())
    }
    fn poll_at(&mut self,key:String,load:impl FnOnce()->Option<Vec<u8>>+Send+'static,now:std::time::Instant)->Option<Arc<eframe::egui::ColorImage>> {
        self.get(key.clone(),||None);
        if let Some(worker)=&self.worker {
            match worker.results.try_recv() {
                Ok((loaded,bytes))=>{
                    self.pending=false;
                    if loaded==key {self.get(key.clone(),||bytes);}
                },
                Err(std::sync::mpsc::TryRecvError::Disconnected)=>{self.worker=None;self.pending=false;},
                Err(std::sync::mpsc::TryRecvError::Empty)=>{},
            }
        }
        // 最多一个封面读取任务；旧任务结束后只采纳当前歌曲的结果。
        if !self.pending && self.next_poll.is_none_or(|at|now>=at) {
            let interval=match (&self.image,self.unchanged) {(None,_)=>500,(Some(_),0..=2)=>2000,(Some(_),_)=>30_000};
            self.next_poll=Some(now+Duration::from_millis(interval));
            if self.worker.is_none(){self.worker=ArtworkWorker::start();}
            if let Some(worker)=&self.worker{self.pending=worker.requests.send((key,Box::new(load))).is_ok();}
        }
        self.image.clone()
    }
    fn get(&mut self, key:String, load:impl FnOnce()->Option<Vec<u8>>)->Option<Arc<eframe::egui::ColorImage>> {
        if self.key!=key {self.key=key;self.bytes.clear();self.image=None;self.next_poll=None;self.unchanged=0;}
        // 封面可能晚于歌名更新；每次检查内容，只在图片变化时重新解码。
        if let Some(bytes)=load() {
            if bytes==self.bytes {self.unchanged=self.unchanged.saturating_add(1);}
            else {
                self.unchanged=0;
                if let Some(image)=decode_artwork(&bytes) {
                    if self.image.as_deref()!=Some(&image){self.image=Some(Arc::new(image));}
                }
                self.bytes=bytes;
            }
        }
        self.image.clone()
    }
}

fn decode_artwork(bytes:&[u8])->Option<eframe::egui::ColorImage> {
    let decoded=(||{
        if bytes.len()>8*1024*1024{return None;}
        let mut reader=image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format().ok()?;
        let mut limits=image::Limits::default();limits.max_image_width=Some(4096);limits.max_image_height=Some(4096);limits.max_alloc=Some(64*1024*1024);
        reader.limits(limits);reader.decode().ok()
    })();
    let Some(decoded)=decoded else{crate::resources::REJECTED_DATA.fetch_add(1,std::sync::atomic::Ordering::Relaxed);return None;};
    let image=decoded.thumbnail(256,256).to_rgba8();
    Some(eframe::egui::ColorImage::from_rgba_unmultiplied([image.width() as usize,image.height() as usize],image.as_raw()))
}

#[cfg(windows)]
#[derive(Debug)]
pub(crate) struct MediaQueryError {
    stage: &'static str,
    operation: Option<&'static str>,
    kind: &'static str,
    hresult: Option<u32>,
}

#[cfg(windows)]
impl MediaQueryError {
    pub(crate) fn new(stage: &'static str, kind: &'static str) -> Self {
        Self { stage, operation: None, kind, hresult: None }
    }

    pub(crate) fn windows(stage: &'static str, error: windows::core::Error) -> Self {
        Self { hresult: Some(error.code().0 as u32), ..Self::new(stage, "WindowsError") }
    }

    fn in_operation(self, operation: &'static str) -> Self {
        Self { operation: Some(operation), ..self }
    }

    pub(crate) fn json(self) -> serde_json::Value {
        use serde_json::json;
        let stage = self.operation.map_or_else(|| self.stage.to_owned(), |operation| format!("{operation}.{}", self.stage));
        let mut value = json!({"Stage": stage, "Kind": self.kind});
        if let Some(code) = self.hresult {
            value["HRESULT"] = json!(format!("0x{code:08X}"));
        }
        value
    }
}

#[cfg(windows)]
fn media_result<T:windows::core::RuntimeType+'static>(start:impl FnOnce()->windows::core::Result<windows::Foundation::IAsyncOperation<T>>)->Option<T>{
    media_result_in(&crate::resources::ASYNC,start).ok()
}

/// 封面请求单独计数：播放器的封面接口卡住时，最多占满封面自己的名额，不影响歌名、进度和播放控制。
#[cfg(windows)]
fn artwork_result<T:windows::core::RuntimeType+'static>(start:impl FnOnce()->windows::core::Result<windows::Foundation::IAsyncOperation<T>>)->Option<T>{
    media_result_in(&crate::resources::ASYNC_ARTWORK,start).ok()
}

#[cfg(windows)]
fn media_result_in<T:windows::core::RuntimeType+'static>(lane:&'static crate::resources::Lane,start:impl FnOnce()->windows::core::Result<windows::Foundation::IAsyncOperation<T>>)->Result<T,MediaQueryError>{
    media_result_for(lane,"",start)
}

#[cfg(windows)]
fn media_result_for<T:windows::core::RuntimeType+'static>(lane:&'static crate::resources::Lane,source:&str,start:impl FnOnce()->windows::core::Result<windows::Foundation::IAsyncOperation<T>>)->Result<T,MediaQueryError>{
    // 逐个读取播放器时，单个失效会话不能让后面的所有播放器也进入退避。
    thread_local!{static RETRY_AT:std::cell::RefCell<Vec<(String,std::time::Instant)>>=const{std::cell::RefCell::new(Vec::new())};}
    let now=std::time::Instant::now();
    if RETRY_AT.with_borrow_mut(|entries|{
        entries.retain(|(_,at)|now<*at);
        entries.iter().any(|(id,_)|id==source)
    }){return Err(MediaQueryError::new("Start","RetryBackoff"));}
    let defer=|until|RETRY_AT.with_borrow_mut(|entries|{
        if entries.len()>=32 {entries.remove(0);}
        entries.push((source.to_owned(),until));
    });
    // 必须在创建 WinRT 请求之前占用名额；超时请求保留到确认终止。
    crate::resources::PENDING.reap(now);
    let lease=lane.acquire().ok_or_else(||MediaQueryError::new("Start","CapacityReached"))?;
    let operation=start().map_err(|error|{
        defer(now+Duration::from_secs(2));
        MediaQueryError::windows("Start",error)
    })?;
    let start=std::time::Instant::now();
    loop {
        let status=operation.Status();
        if status.as_ref().is_ok_and(|status|*status!=windows::Foundation::AsyncStatus::Started){break;}
        if start.elapsed()>=Duration::from_millis(500){
            let _=operation.Cancel();
            crate::resources::TIMEOUTS.fetch_add(1,std::sync::atomic::Ordering::Relaxed);
            let after=std::time::Instant::now()+Duration::from_secs(30);
            defer(after);
            crate::resources::PENDING.retain(lease,move||operation.Status().is_ok_and(|status|status!=windows::Foundation::AsyncStatus::Started) && operation.Close().is_ok(),after);
            return Err(match status {
                Ok(_) => MediaQueryError::new("Status","Timeout"),
                Err(error) => MediaQueryError::windows("Status",error),
            });
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let result=operation.GetResults().map_err(|error|MediaQueryError::windows("GetResults",error));
    let _=operation.Close();
    result
}

#[cfg(windows)]
fn read_artwork(props:&windows::Media::Control::GlobalSystemMediaTransportControlsSessionMediaProperties)->Option<Vec<u8>> {
    use windows::core::Interface;
    use windows::Storage::Streams::DataReader;
    let stream=artwork_result(||props.Thumbnail()?.OpenReadAsync())?;
    let size=stream.Size().ok()?;
    if size==0 || size>8*1024*1024 {return None;}
    let reader=DataReader::CreateDataReader(&stream.GetInputStreamAt(0).ok()?).ok()?;
    let count=artwork_result::<u32>(||reader.LoadAsync(size as u32)?.cast())?;
    if count!=size as u32 {return None;}
    let mut bytes=vec![0;count as usize];
    reader.ReadBytes(&mut bytes).ok()?;
    Some(bytes)
}

/// QQ 音乐在系统媒体会话里的身份名：22.76 及以前是 `QQMusic.exe`，22.82 起改为 `Tencent.QQMusic`。
/// 进度拖动、音量都要认出它；会话查找仍用原始身份名。
pub(crate) fn is_qqmusic(source:&str)->bool {
    matches!(source.to_ascii_lowercase().as_str(),"qqmusic"|"qqmusic.exe"|"tencent.qqmusic")
}

pub type Shared = Arc<Mutex<NowPlaying>>;

pub fn shared() -> Shared {
    Arc::new(Mutex::new(NowPlaying::default()))
}

fn choose_media(system:Option<NowPlaying>,native:Option<NowPlaying>)->Option<NowPlaying>{
    if let (Some(system),Some(native))=(&system,&native){
        if system.source.eq_ignore_ascii_case("cloudmusic.exe") && native.source.eq_ignore_ascii_case("cloudmusic.exe"){
            // SMTC 与网易云日志的歌手分隔符、合唱署名写法不同；按规范化后的歌名与歌手集合判断，避免同一首歌丢失 song_id。
            // 系统会话常只报主艺人（如「雄之助」对「雄之助、WaMi」），署名一方包含另一方也算同一首（#202）。
            let same=crate::lyrics::song_relation(&system.title,&system.artist,&native.title,&native.artist).is_some();
            let newer=match (native.event_time_ms,system.event_time_ms){(Some(n),Some(s))=>Some(n>s),_=>None};
            let use_native=newer.unwrap_or(same && system.playing==native.playing);
            let mut media=if use_native{native.clone()}else{system.clone()};
            if same {
                let fallback=if use_native{system}else{native};
                if media.artist.is_empty(){media.artist=fallback.artist.clone();}
                if media.duration<=0.0{media.duration=fallback.duration;}
                if media.song_id.is_none(){media.song_id=fallback.song_id;}
                if media.artwork.is_none(){media.artwork=system.artwork.clone().or_else(||native.artwork.clone());}
            }
            // 网易云的系统媒体会话长期不上报时间轴（Position / EndTime 恒为 0，也没有采样时刻）。
            // 上面按事件时间选出的可能只是「元数据更新」的那一路；SMTC 时间戳或歌名写法一抖动，
            // 就会选中它并同时丢掉歌词滚动、总时长和进度条跳转。同一首歌的时间轴始终以本机日志为准。
            let same_track=same || media.title==native.title;
            if same_track && native.duration>0.0 && native.sampled_at.is_some() {
                media.position=native.position;
                media.duration=native.duration;
                media.sampled_at=native.sampled_at;
                if media.event_time_ms.is_none(){media.event_time_ms=native.event_time_ms;}
                if media.song_id.is_none(){media.song_id=native.song_id;}
            }
            return Some(media);
        }
    }
    if system.as_ref().is_some_and(|m|m.playing && m.is_music()){system}
    else if native.as_ref().is_some_and(|m|m.playing && m.is_music()){native}
    else if system.as_ref().is_some_and(NowPlaying::is_music){system}
    else{native.or(system)}
}

fn media_rank(media:&NowPlaying)->u8{
    match (media.is_music(),media.playing){(true,true)=>0,(true,false)=>1,(false,true)=>2,_=>3}
}

fn session_rank(media:&NowPlaying, browser_audio:bool)->u8 {
    if browser_audio && media.browser_audio() { u8::from(!media.playing) } else { media_rank(media) }
}

fn choose_media_for_source(system:Option<NowPlaying>,native:Option<NowPlaying>,previous:&str,native_pending:bool)->Option<NowPlaying>{
    // 暂停或载入下一首时保留控制对象，其他客户端开始播放则照常切换。
    if previous.eq_ignore_ascii_case("cloudmusic.exe") && !system.as_ref().is_some_and(|m|m.playing && m.is_music())
        && (native.is_some() || native_pending) {
        if native.is_some() && system.as_ref().is_some_and(|m|m.source.eq_ignore_ascii_case(previous)){return choose_media(system,native);}
        return native;
    }
    choose_media(system,native)
}

#[cfg(windows)]
type EventToken=windows::Foundation::EventRegistrationToken;
#[cfg(windows)]
type EventRegistration<'a>=(&'a dyn Fn()->windows::core::Result<EventToken>,&'a dyn Fn(EventToken)->windows::core::Result<()>);

/// 同组事件全部成功才保留；中途失败时注销已登记的回调。
#[cfg(windows)]
fn register_media_events<const N:usize>(events:[EventRegistration<'_>;N])->windows::core::Result<[EventToken;N]>{
    let mut tokens=[EventToken::default();N];
    for (index,(register,_)) in events.iter().enumerate() {
        match register() {
            Ok(token)=>tokens[index]=token,
            Err(error)=>{
                for ((_,remove),token) in events.iter().zip(&tokens[..index]) {let _=remove(*token);}
                return Err(error);
            }
        }
    }
    Ok(tokens)
}

/// 系统媒体会话切歌、暂停或跳转时提前唤醒采样线程。
#[cfg(windows)]
struct MediaEvents {
    wake:std::thread::Thread,
    manager:Option<(windows::Media::Control::GlobalSystemMediaTransportControlsSessionManager,[EventToken;2])>,
    sessions:Vec<(windows::Media::Control::GlobalSystemMediaTransportControlsSession,[EventToken;3])>,
    manager_failed:bool,
    sessions_complete:bool,
}
#[cfg(windows)]
impl MediaEvents {
    fn new()->Self {Self{wake:std::thread::current(),manager:None,sessions:Vec::new(),manager_failed:false,sessions_complete:false}}
    /// 事件已正常登记，可以放慢定时检查。
    fn active(&self)->bool {self.manager.is_some() && self.sessions_complete}
    fn sync(&mut self,manager:&windows::Media::Control::GlobalSystemMediaTransportControlsSessionManager,sessions:&[windows::Media::Control::GlobalSystemMediaTransportControlsSession]) {
        use windows::Foundation::TypedEventHandler;
        if self.manager_failed {return;}
        if self.manager.as_ref().is_some_and(|(m,_)|m!=manager) {self.release();}
        if self.manager.is_none() {
            let (a,b)=(self.wake.clone(),self.wake.clone());
            let a=TypedEventHandler::new(move|_,_|{a.unpark();Ok(())});
            let b=TypedEventHandler::new(move|_,_|{b.unpark();Ok(())});
            let tokens=register_media_events([
                (&||manager.SessionsChanged(&a),&|token|manager.RemoveSessionsChanged(token)),
                (&||manager.CurrentSessionChanged(&b),&|token|manager.RemoveCurrentSessionChanged(token)),
            ]);
            match tokens {Ok(tokens)=>self.manager=Some((manager.clone(),tokens)),Err(_)=>{self.manager_failed=true;return;}}
        }
        // 已退出的会话注销事件；新出现的会话登记。
        self.sessions.retain(|(session,tokens)|{
            let keep=sessions.contains(session);
            if !keep {let _=session.RemoveMediaPropertiesChanged(tokens[0]);let _=session.RemovePlaybackInfoChanged(tokens[1]);let _=session.RemoveTimelinePropertiesChanged(tokens[2]);}
            keep
        });
        for session in sessions {
            if self.sessions.iter().any(|(known,_)|known==session) {continue;}
            let (a,b,c)=(self.wake.clone(),self.wake.clone(),self.wake.clone());
            let a=TypedEventHandler::new(move|_,_|{a.unpark();Ok(())});
            let b=TypedEventHandler::new(move|_,_|{b.unpark();Ok(())});
            let c=TypedEventHandler::new(move|_,_|{c.unpark();Ok(())});
            let tokens=register_media_events([
                (&||session.MediaPropertiesChanged(&a),&|token|session.RemoveMediaPropertiesChanged(token)),
                (&||session.PlaybackInfoChanged(&b),&|token|session.RemovePlaybackInfoChanged(token)),
                (&||session.TimelinePropertiesChanged(&c),&|token|session.RemoveTimelinePropertiesChanged(token)),
            ]);
            if let Ok(tokens)=tokens {self.sessions.push((session.clone(),tokens));}
        }
        // 会话登记不完整时沿用原定时间隔，并在下一轮补登记。
        self.sessions_complete=self.sessions.len()==sessions.len();
    }
    fn release(&mut self) {
        for (session,tokens) in self.sessions.drain(..) {
            let _=session.RemoveMediaPropertiesChanged(tokens[0]);let _=session.RemovePlaybackInfoChanged(tokens[1]);let _=session.RemoveTimelinePropertiesChanged(tokens[2]);
        }
        if let Some((manager,tokens))=self.manager.take() {let _=manager.RemoveSessionsChanged(tokens[0]);let _=manager.RemoveCurrentSessionChanged(tokens[1]);}
        self.sessions_complete=false;
    }
}
#[cfg(windows)]
impl Drop for MediaEvents {fn drop(&mut self){self.release();}}

/// 系统事件可用时的定时检查间隔：系统会话的变化由事件即时唤醒，只需低频兜底；
/// 进度靠读播放器内存的来源（酷狗、网易云、波点、酷我）没有事件，仍按原间隔读取。
fn event_interval(requested:u32,idle:bool,source:&str)->u32 {
    if idle {return idle_interval(requested).max(3000);}
    let memory=matches!(source.to_ascii_lowercase().as_str(),"kugou"|"kugou.exe"|"cloudmusic.exe"|"bodian_pc.exe"|"kwmusic.exe");
    if memory {requested}else{requested.max(1000)}
}

#[cfg(windows)]
fn query(artwork:&mut ArtworkCache) -> Option<NowPlaying> {
    let result=query_system(artwork);artwork.system_result(result,std::time::Instant::now())
}

#[cfg(windows)]
fn query_system(artwork:&mut ArtworkCache) -> Result<Option<SystemSample>,()> {
    use windows::Media::Control::GlobalSystemMediaTransportControlsSessionManager;

    if artwork.manager.is_none(){artwork.manager=media_result(GlobalSystemMediaTransportControlsSessionManager::RequestAsync);}
    let mgr=artwork.manager.clone().ok_or(())?;
    let current=mgr.GetCurrentSession().ok();
    let mut sessions=current.iter().cloned().collect::<Vec<_>>();
    let all=mgr.GetSessions().map_err(|_|{artwork.manager=None;artwork.events=None;})?;
    for session in all{if !sessions.contains(&session){sessions.push(session);}}
    artwork.events.get_or_insert_with(MediaEvents::new).sync(&mgr,&sessions);
    if sessions.is_empty(){return Ok(None);}
    // 先比较全部会话；视频不能遮挡音乐，封面只为最终选中的会话读取。
    let previous=artwork.system.as_ref().map(|(sample,_)|sample.media.source.clone());
    let mut unreadable_previous=false;
    let browser_audio=artwork.browser_audio;
    let (session,mut sample)=sessions.iter().filter_map(|session|{
        let media=read_session(session,artwork);
        if media.is_none() && session.SourceAppUserModelId().ok().is_some_and(|id|previous.as_deref()==Some(id.to_string().as_str())){unreadable_previous=true;}
        media.map(|media|(session,media))
    })
        .min_by_key(|(_,sample)|session_rank(&sample.media,browser_audio)).ok_or(())?;
    let media=&mut sample.media;
    music_log::player(&media.source);
    // 当前播放器正在重载时，不把暂停中的另一客户端当成用户切换了播放源。
    if session_rank(media,browser_audio)>0 && unreadable_previous{return Err(());}
    // 异步读取仍要核对系统原文，尤其不能在两首歌都显示省略号时串用封面。
    let title=media.title.clone();
    let (key,any_artist)=artwork.prepare_track(&mut sample);
    let session=session.clone();
    sample.media.artwork=artwork.poll(key,move ||{
        let props=artwork_result(||session.TryGetMediaPropertiesAsync())?;
        if media_text(props.Title())?!=title{return None;}
        if let Some(artist)=any_artist {if media_text(props.Artist())?!=artist{return None;}}
        read_artwork(&props)
    });
    Ok(Some(sample))
}

#[cfg(windows)]
fn media_text(value:windows::core::Result<windows::core::HSTRING>)->Option<String>{
    let value=value.unwrap_or_default();
    if value.len()>4096{crate::resources::REJECTED_DATA.fetch_add(1,std::sync::atomic::Ordering::Relaxed);return None;}
    Some(value.to_string())
}

#[cfg(windows)]
#[derive(Default)]
struct KugouTimeline {
    track: Option<(String, String)>,
    system: Option<(Option<u64>, Option<f64>, f64)>,
    stale_system: Option<(Option<u64>, Option<f64>, f64)>,
    position: Option<f64>,
    previous_track: Option<(f64, std::time::Instant)>,
}

#[cfg(windows)]
impl KugouTimeline {
    fn begin(&mut self, title:&str, artist:&str, stamp:Option<u64>, raw:Option<f64>, duration:f64, now:std::time::Instant)->bool {
        if !self.track.as_ref().is_some_and(|(t,a)|t==title && a==artist) {
            self.track=Some((title.to_owned(),artist.to_owned()));
            self.stale_system=self.system;
            self.previous_track=self.position.take().map(|pos|(pos,now));
        }
        self.system=Some((stamp,raw,duration));
        if self.system==self.stale_system {return false;}
        self.stale_system=None;
        true
    }

    fn fallback(&mut self, pos:f64, duration:f64, now:std::time::Instant)->Option<f64> {
        if !pos.is_finite() || pos<0.0 || (duration>0.0 && pos>duration+1.0) {return None;}
        if let Some((old,at))=self.previous_track {
            let elapsed=now.saturating_duration_since(at).as_secs_f64();
            if pos>2.0 && (old-1.0..=old+elapsed+2.0).contains(&pos) {return None;}
        }
        self.previous_track=None;
        self.position=Some(pos);
        Some(pos)
    }
}

#[cfg(all(test, windows))]
#[test]
fn kugou_track_change_rejects_the_previous_timeline_and_accepts_a_new_position() {
    let now=std::time::Instant::now();
    let mut clock=KugouTimeline::default();
    assert!(clock.begin("第一首","歌手",Some(10),Some(58.0),180.0,now));
    assert_eq!(clock.fallback(58.0,180.0,now),Some(58.0));
    assert!(!clock.begin("第二首","歌手",Some(10),Some(58.0),180.0,now));
    assert_eq!(clock.fallback(59.0,220.0,now),None);
    assert!(!clock.begin("第二首","歌手",Some(10),Some(58.0),180.0,now));
    assert_eq!(clock.fallback(0.0,220.0,now),Some(0.0));
    assert!(clock.begin("第二首","歌手",Some(20),Some(1.0),220.0,now));
}

#[cfg(any(windows,test))]
pub(crate) fn timeline_duration(source:&str,ticks:i64,raw:Option<f64>)->f64 {
    const SECOND:i64=10_000_000;
    const WRAP:i64=1<<32;
    let reported=ticks as f64/SECOND as f64;
    if !is_qqmusic(source) {return reported;}
    // #662：QQ 音乐把整秒曲长转成 100ns 后只保留了低 32 位。
    // 仅在补回一次回绕恰好得到整秒时还原，普通毫秒时长保持原值。
    let duration=if (1..WRAP).contains(&ticks) && (ticks+WRAP)%SECOND==0 {
        ((ticks+WRAP)/SECOND) as f64
    }else{reported};
    // 只相信播放器原始位置，事件时间外推和曲尾舍入不应导致重新取词。
    if raw.is_some_and(|p|p>duration+1.0) {0.0}else{duration}
}

#[test]
fn qq_wrapped_end_time_recovers_long_track_without_changing_other_sessions(){
    let end=1_835_032_704;
    for source in ["QQMusic.exe","Tencent.QQMusic"] {
        assert_eq!(timeline_duration(source,end,Some(1.0)),613.0);
        assert_eq!(timeline_duration(source,end,Some(227.0)),613.0);
        assert_eq!(timeline_duration(source,1_835_000_000,Some(183.8)),183.5);
        assert_eq!(timeline_duration(source,1_835_000_000,Some(227.0)),0.0);
        assert_eq!(timeline_duration(source,6_130_000_000,Some(227.0)),613.0);
        assert_eq!(timeline_duration(source,0,Some(0.0)),0.0);
    }
    assert_eq!(timeline_duration("Other.exe",end,Some(227.0)),183.5032704);
}

#[cfg(windows)]
fn read_session(session:&windows::Media::Control::GlobalSystemMediaTransportControlsSession,artwork:&mut ArtworkCache)->Option<SystemSample>{
    let source=media_text(session.SourceAppUserModelId())?;
    let props=media_result_for(&crate::resources::ASYNC,&source,||session.TryGetMediaPropertiesAsync()).ok()?;
    let title = media_text(props.Title())?;
    let mut artist = media_text(props.Artist())?;
    if title.is_empty() {
        return None;
    }
    let mut playing = false;
    let mut position = 0.0;
    let mut duration = 0.0;
    let mut sampled_at=None;
    let mut event_time_ms=None;
    let mut raw_position=None;
    let mut playback_type=props.PlaybackType().ok().and_then(|kind|kind.Value().ok());
    if let Ok(info) = session.GetPlaybackInfo() {
        let info_type=info.PlaybackType().ok().and_then(|kind|kind.Value().ok());
        if playback_type.is_none() || info_type.is_some_and(|kind|kind.0==2){playback_type=info_type;}
        if let Ok(status) = info.PlaybackStatus() {
            playing = status == windows::Media::Control::GlobalSystemMediaTransportControlsSessionPlaybackStatus::Playing;
        }
    }
    if let Ok(tl) = session.GetTimelineProperties() {
        event_time_ms=tl.LastUpdatedTime().ok().and_then(|at|at.UniversalTime.checked_sub(116444736000000000))
            .filter(|at|*at>0).map(|at|at as u64/10000);
        sampled_at=Some(std::time::Instant::now());
        if let Ok(p) = tl.Position() {
            position = p.Duration as f64 / 10_000_000.0;
            raw_position=Some(position);
        }
        // SMTC 只在事件发生时更新 Position；播放中要按 LastUpdatedTime 外推到「现在」。
        if playing {
            if let Ok(at) = tl.LastUpdatedTime() {
                let now = unsafe { windows::Win32::System::SystemInformation::GetSystemTimeAsFileTime() };
                let now = ((now.dwHighDateTime as i64) << 32) | now.dwLowDateTime as i64;
                let lag = (now - at.UniversalTime) as f64 / 10_000_000.0;
                if (0.0..86_400.0).contains(&lag) {
                    position += lag;
                }
            }
        }
        if let Ok(e) = tl.EndTime() {
            duration = timeline_duration(&source,e.Duration,raw_position);
        }
    }
    let mut has_position=position>0.0 || duration>0.0 || event_time_ms.is_some();
    if source.eq_ignore_ascii_case("cloudmusic.exe") && duration<=0.0 {
        if let Some((current,total))=netease_timeline::timeline(playing) {
            // 自动适配的版本只有进度，时长由网易云本机数据补齐。
            raw_position=None;
            position=current;if total>0.0{duration=total;}sampled_at=Some(std::time::Instant::now());has_position=true;
        }
    }
    if source.to_ascii_lowercase().contains("kugou") {
        let clock=&mut artwork.kugou_timeline;
        let now=std::time::Instant::now();
        let fresh=clock.begin(&title,&artist,event_time_ms,raw_position,duration,now);
        if !fresh {duration=0.0;event_time_ms=None;}
        has_position=fresh && duration>0.0 && raw_position.is_some_and(|p|
            (0.0..=duration).contains(&p) && (p>0.0 || event_time_ms.is_some()));
        if let Some((singer,total))=artwork.kugou.get(&title,&artist,duration<=0.0) {
            artist=singer;
            if duration<=0.0{duration=total;}
        }
        if has_position {
            position=position.min(duration);
            clock.position=Some(position);
            clock.previous_track=None;
        } else {
            raw_position=None;
            let reading=netease_timeline::kugou_position(playing)
                .and_then(|pos|clock.fallback(pos,duration,now));
            position=reading.unwrap_or(0.0);
            has_position=reading.is_some();
            sampled_at=reading.map(|_|std::time::Instant::now());
        }
    }
    let mut album=media_text(props.AlbumTitle())?;
    if apple_music::is_source(&source){
        (artist,album)=apple_music::metadata(artist,album);
    }
    if !has_position{sampled_at=None;}
    let playback_type=match playback_type.map(|kind|kind.0){Some(1)=>MediaKind::Music,Some(2)=>MediaKind::Video,_=>MediaKind::Unknown};
    let media=NowPlaying { title, artist, album, source, song_id:None, playing, position, sampled_at, event_time_ms, duration, artwork:None, playback_type, play_mode:PlayMode::Unknown, volume:None };
    Some(SystemSample{media,raw_position})
}

#[cfg(not(windows))]
fn query(_artwork:&mut ArtworkCache) -> Option<NowPlaying> {
    None
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Transport {
    Toggle,
    Next,
    Prev,
    /// 跳到第几秒。
    Seek(f64),
    SetVolume(u32),
    SetMute(bool),
}

type ControlRequest=(Transport,String,std::time::Instant,Option<std::sync::mpsc::SyncSender<bool>>);
pub struct ControlWorker {requests:std::sync::mpsc::SyncSender<ControlRequest>}
impl ControlWorker {
    pub fn start(ctx:eframe::egui::Context)->Option<Self>{
        Self::start_with(ctx,|command,source|match command{
            Transport::Seek(seconds)=>seek(seconds,source),
            Transport::SetVolume(percent)=>crate::music_volume::set_volume(source,percent),
            Transport::SetMute(muted)=>crate::music_volume::set_mute(source,muted),
            _=>{control(command,source);true}
        })
    }
    fn start_with(ctx:eframe::egui::Context,handle:impl Fn(Transport,&str)->bool+Send+'static)->Option<Self>{
        let (requests,rx)=std::sync::mpsc::sync_channel::<ControlRequest>(8);
        crate::resources::CONTROL.spawn(move||{
            let _apartment=init_winrt();
            while let Ok(first)=rx.recv(){
                // 拖动进度条会连续排入多次跳转；QQ 音乐的跳转要遍历播放器界面并等待回读，只执行同一播放器的最后一次。
                let mut batch=vec![first];
                while let Ok(next)=rx.try_recv(){batch.push(next);}
                let mut batch=batch.into_iter().peekable();
                while let Some((command,source,created,result))=batch.next(){
                    let superseded=batch.peek().is_some_and(|next|next.1==source && matches!((command,next.0),
                        (Transport::Seek(_),Transport::Seek(_)) | (Transport::SetVolume(_),Transport::SetVolume(_))));
                    let success=if superseded {false}
                        else if created.elapsed()>Duration::from_secs(5){crate::resources::CONTROL_DROPPED.fetch_add(1,std::sync::atomic::Ordering::Relaxed);false}
                        else{handle(command,&source)};
                    if let Some(tx)=result{let _=tx.try_send(success);ctx.request_repaint();}
                }
            }
        })?;
        Some(Self{requests})
    }
    pub fn submit(&self,command:Transport,source:String)->Result<Option<std::sync::mpsc::Receiver<bool>>,()>{
        let (result,receiver)=if matches!(command,Transport::Seek(_)|Transport::SetVolume(_)|Transport::SetMute(_)){let (tx,rx)=std::sync::mpsc::sync_channel(1);(Some(tx),Some(rx))}else{(None,None)};
        self.requests.try_send((command,source,std::time::Instant::now(),result)).map_err(|_|{crate::resources::CONTROL_DROPPED.fetch_add(1,std::sync::atomic::Ordering::Relaxed);})?;
        Ok(receiver)
    }
}

/// 控制当前媒体会话（播放/暂停、上一首、下一首）。
#[cfg(windows)]
pub fn control(cmd: Transport,source:&str) {
    if let Transport::SetVolume(percent)=cmd {crate::music_volume::set_volume(source,percent);return;}
    if let Transport::SetMute(muted)=cmd {crate::music_volume::set_mute(source,muted);return;}
    if let Transport::Seek(seconds)=cmd {let _=seek(seconds,source);return;}
    if source.eq_ignore_ascii_case("bodian_pc.exe"){let _=bodian::control(cmd);return;}
    if source.eq_ignore_ascii_case("kwmusic.exe"){let _=kuwo::control(cmd);return;}
    use windows::Media::Control::GlobalSystemMediaTransportControlsSessionManager;
    let _apartment=init_winrt();
    let session=media_result(GlobalSystemMediaTransportControlsSessionManager::RequestAsync)
        .and_then(|mgr|mgr.GetSessions().ok()).and_then(|sessions|sessions.into_iter().find(|session|session.SourceAppUserModelId().ok().is_some_and(|id|id.to_string()==source)));
    let Some(session)=session else{
        if source.eq_ignore_ascii_case("cloudmusic.exe"){netease_playback::control(cmd);}
        return;
    };
    let _=media_result(||match cmd {
        Transport::Toggle => session.TryTogglePlayPauseAsync(),
        Transport::Next => session.TrySkipNextAsync(),
        Transport::Prev => session.TrySkipPreviousAsync(),
        Transport::Seek(secs) => session.TryChangePlaybackPositionAsync((secs.max(0.0) * 10_000_000.0) as i64),
        Transport::SetVolume(_)|Transport::SetMute(_)=>unreachable!(),
    });
}

#[cfg(not(windows))]
pub fn control(_cmd: Transport,_source:&str) {}

/// 该播放来源是否支持读取播放模式。QQ 音乐不上报 SMTC 循环/随机状态，
/// 但底栏模式按钮的 UIA 名称可读，因此同样能在岛上显示当前模式。
pub fn supports_play_mode(source:&str)->bool {
    source.eq_ignore_ascii_case("cloudmusic.exe") || is_qqmusic(source)
}

/// 是否支持「从岛上直接点一下就切换」。网易云走日志/UIA，QQ 音乐走真实鼠标点击
/// 底栏按钮弹出的模式菜单，两者都能从岛上直接切档。
pub fn can_cycle_play_mode(source:&str)->bool {
    source.eq_ignore_ascii_case("cloudmusic.exe") || is_qqmusic(source)
}

/// 轮询线程记住当前来源，因为 Cmd::CyclePlayMode 不带参数，需要靠它分发实现。
fn remember_mode_backend(source:&str) {
    let value=if source.eq_ignore_ascii_case("cloudmusic.exe"){1}
        else if is_qqmusic(source){2}else{0};
    MODE_BACKEND.store(value,std::sync::atomic::Ordering::Relaxed);
}

/// 切到下一个播放模式：网易云走日志/UIA，QQ 音乐真实点击底栏模式菜单。
#[cfg(windows)]
pub fn cycle_play_mode()->bool {
    match MODE_BACKEND.load(std::sync::atomic::Ordering::Relaxed) {
        2=>qqmusic_playmode::cycle(),
        _=>netease_playback::cycle_play_mode(),
    }
}

#[cfg(not(windows))]
pub fn cycle_play_mode()->bool {false}

/// 播放来源的可读名称：用于悬停提示与「已切换」文案。
pub fn app_label(source:&str)->String {
    let source=source.trim();
    if source.is_empty(){return "播放器".into();}
    let lower=source.to_lowercase();
    let known=[
        ("cloudmusic","网易云音乐"),
        ("qqmusic","QQ音乐"),
        ("kugou","酷狗音乐"),
        ("kuwo","酷我音乐"),
        ("sodamusic","汽水音乐"),
        ("汽水音乐","汽水音乐"),
        ("spotify","Spotify"),
        ("musicbee","MusicBee"),
        ("foobar","foobar2000"),
        ("aimp","AIMP"),
        ("potplayer","PotPlayer"),
        ("vlc","VLC"),
        ("msedge","Edge 浏览器"),
        ("chrome","Chrome"),
        ("firefox","Firefox"),
        ("brave","Brave"),
        ("opera","Opera"),
    ];
    for (key,name) in known {
        if lower.contains(key){return name.into();}
    }
    // 未知来源：去掉路径与 .exe，保留原名。
    let file=source.rsplit(['\\','/']).next().unwrap_or(source);
    if file.len()>4 && file[file.len()-4..].eq_ignore_ascii_case(".exe") {file[..file.len()-4].to_string()} else {file.to_string()}
}

/// 封面这一下是开关：客户端已经在最前面就收起来，否则切到前面。
/// 浮岛窗口带 `WS_EX_NOACTIVATE`，点它不会抢前台，所以点下的瞬间
/// `GetForegroundWindow()` 就是「客户端现在是不是在最前面」的真实答案。
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
enum WindowToggle { Show, Hide }
fn toggle_action(visible:bool,in_front:bool)->WindowToggle {
    if visible && in_front {WindowToggle::Hide}else{WindowToggle::Show}
}

/// 顶层窗口的静态特征。抽成纯数据，好拿实机抓到的窗口属性直接做单元测试，
/// 不必在测试里真的造几十个 Win32 窗口。
#[derive(Clone,Copy,Debug)]
struct WindowFacts<'a> {
    class:&'a str,
    title:&'a str,
    visible:bool,
    owned:bool,
    width:i32,
    height:i32,
    style:u32,
    ex_style:u32,
}

// 只用这几个样式位，写成常量让判定函数不依赖 windows crate。
const WIN_WS_CAPTION:u32=0x00C0_0000;
const WIN_WS_SYSMENU:u32=0x0008_0000;
const WIN_WS_MINIMIZEBOX:u32=0x0002_0000;
const WIN_WS_THICKFRAME:u32=0x0004_0000;
const WIN_WS_EX_TOOLWINDOW:u32=0x0000_0080;
const WIN_WS_EX_NOACTIVATE:u32=0x0800_0000;

/// 判断顶层窗口是不是播放器主窗口并给出排序分；`None` 表示绝不能当作主窗口。
///
/// 播放器会建几十个辅助窗，QQ 音乐就有一个 1440×753、标题 "TipWindow"、还带
/// 标题栏的隐藏提示窗。旧逻辑只按「有标题 / 可见 / 有标题栏 / 面积大」打分，
/// 主窗口最小化到托盘时反而输给它，点封面就把这块空白大窗 SW_SHOW 出来。
fn main_window_score(f:&WindowFacts)->Option<u16> {
    if f.ex_style & (WIN_WS_EX_TOOLWINDOW|WIN_WS_EX_NOACTIVATE)!=0 {return None;}
    if f.owned {return None;}
    // 主窗口得能像正常窗口那样交互：系统菜单、最小化按钮、可调整边框至少有一个。
    // TipWindow 之类的提示浮层恰好一个都没有。
    if f.style & (WIN_WS_SYSMENU|WIN_WS_MINIMIZEBOX|WIN_WS_THICKFRAME)==0 {return None;}
    let class=f.class.to_ascii_lowercase();
    if class=="ime" || ["msctfime","gdi+","tooltips_","animationtimer","txgflayermask","qqmusic_daemon","qqmusicdummywindow"]
        .iter().any(|prefix|class.starts_with(*prefix)) {return None;}
    let title=f.title.to_ascii_lowercase();
    if ["tipwindow","txmenuwindow","dummy window","gdi+ window","default ime","msctfime ui",
        "molepluginwnd","dynamiclyricwindow","qqmusic_com_wnd"]
        .iter().any(|needle|title.contains(*needle)) {return None;}
    let mut score=0u16;
    if f.visible {score+=8;}
    if !f.title.trim().is_empty(){score+=2;}
    if f.style&WIN_WS_CAPTION!=0 {score+=2;}
    if f.style&WIN_WS_MINIMIZEBOX!=0 {score+=2;}
    // 只对可见窗口算面积分：隐藏的提示窗尺寸再大也不该加分。
    if f.visible && f.width>300 && f.height>200 {score+=2;}
    Some(score)
}

/// 由浮岛藏起来的主窗口（按来源记住）：再点一次封面直接还原，
/// 不用重新枚举——窗口藏起来后打分排序可能选中别的窗口（歌词窗等）。
#[cfg(windows)]
static HIDDEN_WINDOW: Mutex<Option<(String,isize)>> = Mutex::new(None);

/// 取回上次被藏起来的窗口；来源不匹配或窗口已销毁就当作没有。
#[cfg(windows)]
fn take_hidden(source:&str)->Option<windows::Win32::Foundation::HWND> {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::IsWindow;
    let mut slot=HIDDEN_WINDOW.lock().ok()?;
    let (stored,value)=slot.as_ref()?;
    if !stored.eq_ignore_ascii_case(source) {return None;}
    let window=HWND(*value as *mut core::ffi::c_void);
    *slot=None;
    unsafe{IsWindow(window).as_bool().then_some(window)}
}

#[cfg(windows)]
fn remember_hidden(source:&str,window:windows::Win32::Foundation::HWND) {
    if let Ok(mut slot)=HIDDEN_WINDOW.lock() {*slot=Some((source.to_string(),window.0 as isize));}
}

/// 判断窗口是不是「已经在最前面」：必须可见、没最小化，并且就是当前前台窗口
/// （或它的弹出子窗口）。隐藏后系统仍会把它报成前台窗口，所以可见性必须一起看。
#[cfg(windows)]
fn is_in_front(window:windows::Win32::Foundation::HWND)->bool {
    use windows::Win32::UI::WindowsAndMessaging::{GA_ROOT,GetAncestor,GetForegroundWindow,IsIconic,IsWindowVisible};
    unsafe{
        if !IsWindowVisible(window).as_bool() || IsIconic(window).as_bool() {return false;}
        let foreground=GetForegroundWindow();
        foreground==window || GetAncestor(foreground,GA_ROOT)==window
    }
}

/// 收起来：直接 `SW_HIDE`，等同于客户端自己的「关闭到托盘」，播放不中断。
#[cfg(windows)]
fn hide_window(window:windows::Win32::Foundation::HWND) {
    use windows::Win32::UI::WindowsAndMessaging::{SW_HIDE,ShowWindow};
    unsafe{let _=ShowWindow(window,SW_HIDE);}
}

/// 把正在播放的客户端切到前台；没在运行就尝试启动。返回给用户的提示文案。
/// 只做「切窗口 / 拉起进程」这些毫秒级动作，不在这里阻塞等待。
#[cfg(windows)]
pub fn activate(source:&str)->String {
    use windows::core::PCWSTR;
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    let label=app_label(source);
    let candidates=exe_candidates(source);
    if let Some(window)=take_hidden(source) {
        focus_window(window);
        return format!("已切换到{label}");
    }
    if let Some(window)=candidates.iter().find_map(|exe|find_app_window(exe)) {
        let visible=unsafe{windows::Win32::UI::WindowsAndMessaging::IsWindowVisible(window).as_bool()};
        match toggle_action(visible,is_in_front(window)) {
            WindowToggle::Hide=>{
                hide_window(window);
                remember_hidden(source,window);
                return format!("已隐藏{label}");
            }
            WindowToggle::Show=>{
                focus_window(window);
                return format!("已切换到{label}");
            }
        }
    }
    let launch=|target:&str| unsafe {
        let wide:Vec<u16>=target.encode_utf16().chain(std::iter::once(0)).collect();
        let op:Vec<u16>="open\0".encode_utf16().collect();
        let result=ShellExecuteW(None,PCWSTR(op.as_ptr()),PCWSTR(wide.as_ptr()),PCWSTR::null(),PCWSTR::null(),SW_SHOWNORMAL);
        result.0 as usize>32
    };
    // 1) 直接按 exe 名拉起（ShellExecute 会查 App Paths 与 PATH）。
    for exe in &candidates {
        if launch(exe){return format!("正在打开{label}");}
    }
    // 2) 开始菜单快捷方式：很多客户端只有 lnk，没有注册 App Paths。
    if let Some(lnk)=start_menu_shortcut(&label,&candidates) {
        if launch(&lnk.to_string_lossy()) {return format!("正在打开{label}");}
    }
    // 3) UWP / 已注册 AUMID 的应用走应用列表。
    if launch(&format!("shell:AppsFolder\\{source}")) {return format!("正在打开{label}");}
    format!("没找到{label}，请先手动打开一次")
}

/// 播放器来源对应的可执行文件名：按应用音量要拿它去比音频会话。
pub fn player_exe(source:&str)->String {
    #[cfg(windows)]
    {
        exe_candidates(source).into_iter().next().unwrap_or_default()
    }
    #[cfg(not(windows))]
    {
        let _=source;
        String::new()
    }
}

/// 由 SMTC 来源推导可执行文件名候选。
#[cfg(windows)]
fn exe_candidates(source:&str)->Vec<String> {
    let source=source.trim();
    if source.is_empty()||source.contains('!'){return Vec::new();}
    if source.to_lowercase().ends_with(".exe"){return vec![source.to_string()];}
    let aliases=[
        ("汽水音乐","SodaMusic.exe"),
        ("网易云音乐","cloudmusic.exe"),
        ("酷狗音乐","KuGou.exe"),
        ("酷我音乐","KwMusic.exe"),
    ];
    for (key,exe) in aliases {
        if source==key{return vec![exe.to_string()];}
    }
    vec![format!("{source}.exe")]
}

#[cfg(windows)]
unsafe fn process_file_name(pid:u32)->Option<String> {
    use windows::core::PWSTR;
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{OpenProcess,QueryFullProcessImageNameW,PROCESS_NAME_WIN32,PROCESS_QUERY_LIMITED_INFORMATION};
    let process=OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION,false,pid).ok()?;
    let mut path=[0u16;1024];let mut length=path.len() as u32;
    let result=QueryFullProcessImageNameW(process,PROCESS_NAME_WIN32,PWSTR(path.as_mut_ptr()),&mut length);
    let _=CloseHandle(process);
    if result.is_err(){return None;}
    let full=String::from_utf16_lossy(&path[..length as usize]);
    Some(full.rsplit('\\').next().unwrap_or(&full).to_string())
}

/// 找该进程的顶层窗口：先排掉辅助窗，再按「可见 > 有标题 > 可交互样式 > 面积」打分。
/// 一个都挑不出来时返回 `None`，交给 `activate` 用启动客户端的方式兜底，
/// 千万别退而求其次把提示窗 / 计时器窗显示出来。
#[cfg(windows)]
fn find_app_window(exe:&str)->Option<windows::Win32::Foundation::HWND> {
    use windows::Win32::Foundation::{BOOL,HWND,LPARAM,RECT};
    use windows::Win32::System::Threading::GetCurrentProcessId;
    use windows::Win32::UI::WindowsAndMessaging::{EnumWindows,GetClassNameW,GetWindow,GetWindowLongW,GetWindowRect,GetWindowTextW,GetWindowThreadProcessId,GW_OWNER,GWL_EXSTYLE,GWL_STYLE,IsWindowVisible};
    struct Search<'a>{exe:&'a str,best:Option<(u16,HWND)>}
    unsafe extern "system" fn visit(hwnd:HWND,param:LPARAM)->BOOL {
        let search=&mut *(param.0 as *mut Search);
        let mut pid=0u32;
        GetWindowThreadProcessId(hwnd,Some(&mut pid));
        if pid==0||pid==GetCurrentProcessId(){return BOOL(1);}
        if !process_file_name(pid).is_some_and(|name|name.eq_ignore_ascii_case(search.exe)){return BOOL(1);}
        let mut class=[0u16;128];let class_len=GetClassNameW(hwnd,&mut class) as usize;
        let class=String::from_utf16_lossy(&class[..class_len.min(class.len())]);
        let mut title=[0u16;256];let title_len=GetWindowTextW(hwnd,&mut title) as usize;
        let title=String::from_utf16_lossy(&title[..title_len.min(title.len())]);
        let mut rect=RECT::default();let _=GetWindowRect(hwnd,&mut rect);
        let facts=WindowFacts{
            class:&class,title:&title,
            visible:IsWindowVisible(hwnd).as_bool(),
            owned:GetWindow(hwnd,GW_OWNER).is_ok(),
            width:rect.right-rect.left,height:rect.bottom-rect.top,
            style:GetWindowLongW(hwnd,GWL_STYLE) as u32,
            ex_style:GetWindowLongW(hwnd,GWL_EXSTYLE) as u32,
        };
        if let Some(score)=main_window_score(&facts) {
            if search.best.is_none_or(|(old,_)|score>old){search.best=Some((score,hwnd));}
        }
        BOOL(1)
    }
    let mut search=Search{exe,best:None};
    unsafe{let _=EnumWindows(Some(visit),LPARAM(&mut search as *mut Search as isize));}
    search.best.map(|(_,hwnd)|hwnd)
}

/// 把窗口带到前台：先常规恢复，被前台锁挡住时临时挂接输入线程再抢一次。
#[cfg(windows)]
fn focus_window(hwnd:windows::Win32::Foundation::HWND) {
    use windows::Win32::System::Threading::{AttachThreadInput,GetCurrentThreadId};
    use windows::Win32::UI::Input::KeyboardAndMouse::SetFocus;
    use windows::Win32::UI::WindowsAndMessaging::{BringWindowToTop,GetForegroundWindow,GetWindowThreadProcessId,IsIconic,IsWindowVisible,SetForegroundWindow,ShowWindow,SW_RESTORE,SW_SHOW};
    unsafe{
        // 托盘里收起的窗口没有最小化标志，两种恢复都试一遍。
        if IsIconic(hwnd).as_bool(){let _=ShowWindow(hwnd,SW_RESTORE);}
        else{let _=ShowWindow(hwnd,SW_SHOW);}
        // QQ 音乐这类客户端会「隐藏 + 最小化」同时用：SW_RESTORE 未必重新显示，
        // 这里兜一次，免得点了封面只有提示文案、窗口却没出来。
        if !IsWindowVisible(hwnd).as_bool(){let _=ShowWindow(hwnd,SW_SHOW);}
        let _=SetForegroundWindow(hwnd);
        if GetForegroundWindow()==hwnd {return;}
        let foreground=GetForegroundWindow();
        let foreground_thread=GetWindowThreadProcessId(foreground,None);
        let current=GetCurrentThreadId();
        if foreground_thread!=0 && foreground_thread!=current {
            let _=AttachThreadInput(current,foreground_thread,true);
            let _=BringWindowToTop(hwnd);
            let _=SetForegroundWindow(hwnd);
            let _=SetFocus(hwnd);
            let _=AttachThreadInput(current,foreground_thread,false);
        }
    }
}

/// 在开始菜单里按名称找快捷方式：`exe` 精确同名优先，其次包含可读名称。
#[cfg(windows)]
fn start_menu_shortcut(label:&str,candidates:&[String])->Option<std::path::PathBuf> {
    let roots=[
        std::env::var_os("APPDATA").map(|dir|std::path::PathBuf::from(dir).join(r"Microsoft\Windows\Start Menu\Programs")),
        std::env::var_os("PROGRAMDATA").map(|dir|std::path::PathBuf::from(dir).join(r"Microsoft\Windows\Start Menu\Programs")),
    ];
    let stems:Vec<String>=candidates.iter().map(|exe|{
        let lower=exe.to_lowercase();
        if lower.ends_with(".exe"){exe[..exe.len()-4].to_string()}else{exe.clone()}
    }).collect();
    let mut stack:Vec<(std::path::PathBuf,u32)>=roots.into_iter().flatten().map(|dir|(dir,0)).collect();
    let mut loose=None;
    while let Some((dir,depth))=stack.pop() {
        if depth>3{continue;}
        let Ok(entries)=std::fs::read_dir(&dir) else{continue};
        for entry in entries.flatten() {
            let path=entry.path();
            if path.is_dir(){stack.push((path,depth+1));continue;}
            let Some(name)=path.file_stem().and_then(|name|name.to_str()) else{continue};
            if path.extension().is_none_or(|ext|!ext.eq_ignore_ascii_case("lnk")){continue;}
            if stems.iter().any(|stem|name.eq_ignore_ascii_case(stem)){return Some(path);}
            if loose.is_none() && !label.is_empty() && name.contains(label){loose=Some(path);}
        }
    }
    loose
}

#[cfg(not(windows))]
pub fn activate(_source:&str)->String {"当前系统不支持唤起播放器".into()}


/// QQ 音乐自带的 `/seekto <秒>` 命令：由客户端的单实例通道转交给正在运行的 QQ 音乐，不依赖窗口和界面结构，
/// 最小化时同样有效。22.82 起界面改由 QBCore 渲染、点击进度条的回退失效，系统跳转也只回报成功不实际跳转，
/// 这是新版唯一可用的跳转方式（本机 22.82 实测）。只在 QQ 音乐已运行时调用其自身程序，不会启动新的客户端。
/// 方案来自 cayww 的 PR #162。
#[cfg(windows)]
fn qq_seek_command(seconds:f64)->bool{
    let Some(path)=player_process::pids_named("QQMusic.exe").into_iter().find_map(player_process::image_path) else{return false;};
    let directory=std::path::Path::new(&path).parent().map(std::path::Path::to_path_buf);
    let mut command=std::process::Command::new(&path);
    if let Some(directory)=directory {command.current_dir(directory);}
    command.arg("/seekto").arg((seconds.max(0.0).round() as u64).to_string())
        .stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null())
        .spawn().is_ok()
}

/// 跳转在工作线程执行；专用回退必须回读实际位置，避免播放器接口假成功。
#[cfg(windows)]
pub fn seek(seconds:f64,source:&str)->bool {
    if !seconds.is_finite() || seconds<0.0{return false;}
    static LOCK:Mutex<()>=Mutex::new(());
    let Ok(_lock)=LOCK.lock()else{return false;};
    if source.eq_ignore_ascii_case("kwmusic.exe"){return kuwo::seek(seconds);}
    let kugou=matches!(source.to_ascii_lowercase().as_str(),"kugou"|"kugou.exe");
    // 网易云不上报系统时间轴（EndTime 恒为 0），SMTC 的定位调用静默无效，
    // 改由原生通道点它的进度条；时长拿不到就用最近一次记录的兜底。
    if source.eq_ignore_ascii_case("cloudmusic.exe") {
        let fallback=KNOWN_DURATION_MS.load(std::sync::atomic::Ordering::Relaxed) as f64/1000.0;
        if netease_playback::seek(seconds,fallback) {return true;}
    }

    let _apartment=init_winrt();
    use windows::Media::Control::GlobalSystemMediaTransportControlsSessionManager as Manager;
    let session=media_result(Manager::RequestAsync).and_then(|mgr|mgr.GetSessions().ok())
        .and_then(|sessions|sessions.into_iter().find(|s|s.SourceAppUserModelId().ok().is_some_and(|id|id.to_string().eq_ignore_ascii_case(source))));
    if apple_music::is_source(source){return session.as_ref().is_some_and(|session|seek_apple(session,source,seconds));}
    let native=is_qqmusic(source);
    let timeline=||->Option<(f64,f64)>{
        let tl=session.as_ref()?.GetTimelineProperties().ok()?;
        let pos=tl.Position().ok()?.Duration as f64/10_000_000.0;
        Some((pos,timeline_duration(source,tl.EndTime().ok()?.Duration,Some(pos))))
    };
    let duration=timeline().map(|(_,duration)|duration).unwrap_or(0.0);
    let target=if duration>0.0{seconds.min(duration)}else{seconds};
    let enabled=session.as_ref().and_then(|s|s.GetPlaybackInfo().ok()).and_then(|i|i.Controls().ok())
        .and_then(|c|c.IsPlaybackPositionEnabled().ok()).unwrap_or(false);
    let paused_qq=native && session.as_ref().and_then(|s|s.GetPlaybackInfo().ok())
        .and_then(|info|info.PlaybackStatus().ok()).is_some_and(|status|status!=windows::Media::Control::GlobalSystemMediaTransportControlsSessionPlaybackStatus::Playing);
    let accepted=(!(native || kugou) || enabled) && session.as_ref().and_then(|s|media_result(||s.TryChangePlaybackPositionAsync((target*10_000_000.0)as i64)))==Some(true);
    if kugou {
        let arrived=|| {
            let start=std::time::Instant::now();
            loop {
                let reported=timeline().filter(|(_,total)|*total>0.0 && (duration<=0.0 || (*total-duration).abs()<1.5));
                let elapsed=start.elapsed().as_secs_f64();
                if reported.is_some_and(|(pos,_)|seek_arrived(pos,target,elapsed)) {return true;}
                if start.elapsed()>=Duration::from_millis(650) {return false;}
                std::thread::sleep(Duration::from_millis(100));
            }
        };
        let outcome=if accepted && arrived() {Some("系统进度已确认")}
            else if kugou_control::seek(target) {Some("播放器本机接口已受理")}
            else {None};
        music_log::state("酷狗跳转",outcome.unwrap_or("播放器未确认跳转"));
        music_compat::set("KuGou.exe",music_compat::Item::Seek,if outcome.is_some(){music_compat::Support::Ok}
            else{music_compat::Support::Unavailable("播放器未确认目标位置".into())});
        return outcome.is_some();
    }
    if !native{return accepted;}
    // 依次尝试：系统接口 → QQ 音乐自带的 /seekto 命令 → 点击界面进度条（旧版）。每一级都回读位置确认。
    for stage in 0..3 {
        match stage {
            0=>{if !accepted{continue;}}
            1=>{if !qq_seek_command(target){continue;}}
            _=>{if !player_seek::seek(source,target,duration){return false;}}
        }
        let start=std::time::Instant::now();
        let timeout=match stage {0=>Duration::from_millis(600),1=>Duration::from_secs(3),_=>Duration::from_secs(2)};
        let mut pause_requested=false;
        while start.elapsed()<timeout {
            std::thread::sleep(Duration::from_millis(100));
            if timeline().is_some_and(|(current,total)|(total-duration).abs()<1.5 && seek_arrived(current,target,start.elapsed().as_secs_f64())){
                // QQ 的原生进度条会自动续播；确认续播事件后再恢复暂停，避免命令被覆盖。
                if paused_qq && session.as_ref().and_then(|s|s.GetPlaybackInfo().ok()).and_then(|i|i.PlaybackStatus().ok())
                    ==Some(windows::Media::Control::GlobalSystemMediaTransportControlsSessionPlaybackStatus::Playing){
                    if !pause_requested {
                        if session.as_ref().and_then(|s|media_result(||s.TryTogglePlayPauseAsync()))!=Some(true){return false;}
                        pause_requested=true;
                    }
                    continue;
                }
                return true;
            }
        }
    }
    false
}

#[cfg(windows)]
fn seek_apple(session:&windows::Media::Control::GlobalSystemMediaTransportControlsSession,source:&str,seconds:f64)->bool{
    use windows::Media::Control::GlobalSystemMediaTransportControlsSessionPlaybackStatus as Status;
    let status=||session.GetPlaybackInfo().ok()?.PlaybackStatus().ok();
    let Some(before)=status()else{return false;};let paused=before!=Status::Playing;
    let Some(duration)=session.GetTimelineProperties().ok().and_then(|tl|tl.EndTime().ok()).map(|time|time.Duration as f64/10_000_000.0)else{return false;};
    if duration<=0.0{return false;}let target=seconds.min(duration);
    let wait=|timeout:Duration,ready:&dyn Fn()->bool|{
        let start=std::time::Instant::now();
        loop{if ready(){return true;}if start.elapsed()>=timeout{return false;}std::thread::sleep(Duration::from_millis(100));}
    };
    let success=(||{
        // Apple Music 暂停时忽略滑块设置；跳转完成后恢复原来的暂停状态。
        if paused && (media_result(||session.TryPlayAsync())!=Some(true) || !wait(Duration::from_secs(2),&||status()==Some(Status::Playing))){return false;}
        for attempt in 0..2 {
            if !player_seek::seek(source,target,duration){return false;}
            let start=std::time::Instant::now();
            let timeout=if attempt==0{Duration::from_millis(500)}else{Duration::from_secs(2)};
            if wait(timeout,&||session.GetTimelineProperties().ok().is_some_and(|tl|{
                tl.EndTime().ok().is_some_and(|total|(total.Duration as f64/10_000_000.0-duration).abs()<1.5)
                    && tl.Position().ok().is_some_and(|position|seek_arrived(position.Duration as f64/10_000_000.0,target,start.elapsed().as_secs_f64()))
            })){return true;}
        }
        false
    })();
    if paused {
        let mut accepted=media_result(||session.TryPauseAsync())==Some(true);
        let start=std::time::Instant::now();let mut paused_at=None;let mut seen_pause=false;let mut retried=false;
        // 原生滑块可能稍后再次续播，连续确认暂停后才结束；只补发一次暂停。
        while start.elapsed()<Duration::from_secs(3){
            let current=status();
            if current==Some(Status::Paused){
                seen_pause=true;let since=paused_at.get_or_insert_with(std::time::Instant::now);
                if since.elapsed()>=Duration::from_millis(500){return success && accepted;}
            }else{
                paused_at=None;
                if current==Some(Status::Playing) && seen_pause && !retried{accepted&=media_result(||session.TryPauseAsync())==Some(true);retried=true;}
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        return false;
    }
    success
}

#[cfg(not(windows))]
pub fn seek(_seconds:f64,_source:&str)->bool {false}

fn seek_arrived(current:f64,target:f64,elapsed:f64)->bool {
    current.is_finite() && target.is_finite() && current>=target-3.0 && current<=target+elapsed+3.0
}

#[test]
fn seek_confirmation_rejects_unchanged_position_and_accepts_playback_advance(){
    assert!(!seek_arrived(14.0,27.0,2.0));
    assert!(!seek_arrived(180.0,60.0,2.0));
    assert!(seek_arrived(60.0,60.0,0.2));
    assert!(seek_arrived(62.0,60.0,2.0));
    assert!(!seek_arrived(f64::NAN,60.0,2.0));
}

#[cfg(windows)]
struct MediaApartment(windows::Win32::System::Com::CO_MTA_USAGE_COOKIE);
#[cfg(windows)]
impl Drop for MediaApartment {fn drop(&mut self){let _=unsafe{windows::Win32::System::Com::CoDecrementMTAUsage(self.0)};}}
#[cfg(windows)]
fn try_init_winrt()->windows::core::Result<MediaApartment> {unsafe{windows::Win32::System::Com::CoIncrementMTAUsage()}.map(MediaApartment)}
#[cfg(windows)]
fn init_winrt()->Option<MediaApartment> {try_init_winrt().ok()}

#[cfg(windows)]
pub(crate) fn diagnostic_sessions() -> Result<Vec<serde_json::Value>, MediaQueryError> {
    use windows::Media::{
        Control::{GlobalSystemMediaTransportControlsSessionManager as Manager,
            GlobalSystemMediaTransportControlsSessionPlaybackStatus as Status},
        MediaPlaybackType as Kind,
    };
    let _apartment = try_init_winrt().map_err(|error| MediaQueryError::windows("CoIncrementMTAUsage", error))?;
    let manager = media_result_in(&crate::resources::ASYNC, Manager::RequestAsync)
        .map_err(|error| error.in_operation("RequestAsync"))?;
    let sessions = manager.GetSessions().map_err(|error| MediaQueryError::windows("GetSessions", error))?;
    let count = sessions.Size().map_err(|error| MediaQueryError::windows("GetSessions.Size", error))?;
    (0..count).map(|index| {
        let session = sessions.GetAt(index).map_err(|error| MediaQueryError::windows("GetSessions.GetAt", error))?;
        let source = session.SourceAppUserModelId().ok().map(|id| id.to_string());
        let playback = session.GetPlaybackInfo().ok();
        let status = playback.as_ref().and_then(|info| info.PlaybackStatus().ok())
            .map(|status| match status {
                Status::Closed => "Closed",
                Status::Opened => "Opened",
                Status::Changing => "Changing",
                Status::Stopped => "Stopped",
                Status::Playing => "Playing",
                Status::Paused => "Paused",
                _ => "Unknown",
            });
        let kind = playback.and_then(|info| info.PlaybackType().ok())
            .and_then(|kind| kind.Value().ok()).map(|kind| match kind {
                Kind::Music => "Music",
                Kind::Video => "Video",
                Kind::Image => "Image",
                _ => "Unknown",
            });
        let duration = session.GetTimelineProperties().ok()
            .and_then(|timeline| timeline.EndTime().ok()).is_some_and(|end| end.Duration > 0);
        let property_query = media_result_for(&crate::resources::ASYNC, source.as_deref().unwrap_or_default(), || session.TryGetMediaPropertiesAsync());
        let properties = property_query.as_ref().ok();
        let mut row = serde_json::json!({
            "Source": source, "Status": status, "Type": kind, "HasDuration": duration,
            "HasTitle": properties.and_then(|p| p.Title().ok()).is_some_and(|s| !s.is_empty()),
            "HasArtist": properties.and_then(|p| p.Artist().ok()).is_some_and(|s| !s.is_empty()),
            "HasAlbum": properties.and_then(|p| p.AlbumTitle().ok()).is_some_and(|s| !s.is_empty()),
            "HasThumbnail": properties.is_some_and(|p| p.Thumbnail().is_ok()),
        });
        if let Err(error) = property_query {
            row["PropertiesQueryError"] = error.in_operation("TryGetMediaPropertiesAsync").json();
        }
        Ok(row)
    }).collect()
}

#[cfg(not(windows))]
fn init_winrt() {}

// 音乐客户端可能重复上报同一播放位置，保留该位置首次采样的时间。
#[derive(Default)]
struct PlaybackClock { previous: Option<NowPlaying> }
impl PlaybackClock {
    fn update(&mut self, media: &mut NowPlaying) {
        if !media.is_music() || media.sampled_at.is_none() {
            self.previous=None;
            return;
        }
        if let Some(previous)=&self.previous {
            if media.playing && previous.playing && media.source==previous.source
                && media.title==previous.title && media.artist==previous.artist && media.album==previous.album
                && media.song_id==previous.song_id
                && media.position==previous.position && previous.sampled_at.is_some() {
                media.sampled_at=previous.sampled_at;
            }
        }
        self.previous=Some(media.clone());
    }
}

#[test]
fn kugou_repeated_samples_do_not_freeze_lyrics() {
    let mut clock=PlaybackClock::default();
    let start=std::time::Instant::now();
    let mut media=NowPlaying{source:"KuGou.exe".into(),title:"歌曲".into(),artist:"歌手".into(),
        position:42.0,playing:true,sampled_at:Some(start),..Default::default()};
    clock.update(&mut media);
    let lyrics=crate::lyrics::parse_lrc("[00:42.00]第一句\n[00:45.00]第二句");
    for second in 1..=8 {
        let now=start+Duration::from_secs(second);
        media.sampled_at=Some(now);
        clock.update(&mut media);
        let position=media.position+now.duration_since(media.sampled_at.unwrap()).as_secs_f64();
        assert_eq!(position,42.0+second as f64,"重复采样不能把进度拉回原地");
        if second>=3 {assert_eq!(lyrics.index_at(position as f32),Some(1));}
    }
    // 新位置、暂停、恢复、切歌和切换播放器必须建立新的采样基准。
    for (position,playing,title,source) in [(12.0,true,"歌曲","KuGou.exe"),(12.0,false,"歌曲","KuGou.exe"),
        (12.0,true,"歌曲","KuGou.exe"),(12.0,true,"新歌","KuGou.exe"),(12.0,true,"新歌","QQMusic.exe")] {
        let now=media.sampled_at.unwrap()+Duration::from_secs(1);
        media.position=position;media.playing=playing;media.title=title.into();media.source=source.into();media.sampled_at=Some(now);
        clock.update(&mut media);
        assert_eq!(media.sampled_at,Some(now));
        assert_eq!(media.position,position);
    }
}

#[test]
fn other_clients_repeated_samples_keep_the_clock_running() {
    for source in ["QQMusic.exe","SodaMusic.exe","Spotify.exe","cloudmusic.exe","msedge.exe"] {
        let mut clock=PlaybackClock::default();
        let start=std::time::Instant::now();
        let mut media=NowPlaying{source:source.into(),title:"歌曲".into(),artist:"歌手".into(),album:"专辑".into(),
            position:10.0,duration:120.0,playing:true,sampled_at:Some(start),..Default::default()};
        clock.update(&mut media);
        for second in 1..=5 {
            media.sampled_at=Some(start+Duration::from_secs(second));
            clock.update(&mut media);
            assert_eq!(media.sampled_at,Some(start),"{source} 重复位置不能重置采样时刻");
        }
        for position in [16.0,17.0,4.0,90.0] {
            let now=start+Duration::from_secs(10);
            media.position=position;media.sampled_at=Some(now);
            clock.update(&mut media);
            assert_eq!(media.sampled_at,Some(now),"{source} 必须跟随新位置");
        }
        for change in 0..7 {
            let now=start+Duration::from_secs(20+change);
            match change {
                0=>media.playing=false,
                1=>media.playing=true,
                2=>media.title="新歌".into(),
                3=>media.artist="另一歌手".into(),
                4=>media.album="另一专辑".into(),
                5=>media.song_id=Some(123),
                _=>media.source="另一个播放器".into(),
            }
            media.sampled_at=Some(now);clock.update(&mut media);
            assert_eq!(media.sampled_at,Some(now),"{source} 状态变化必须重置时钟");
        }
        // 会话消失或缺少有效时间轴后，恢复时不能沿用旧计时。
        clock.update(&mut NowPlaying::default());
        let now=start+Duration::from_secs(30);
        media.sampled_at=Some(now);clock.update(&mut media);assert_eq!(media.sampled_at,Some(now));
        media.sampled_at=None;clock.update(&mut media);assert_eq!(media.sampled_at,None);
        media.sampled_at=Some(now);clock.update(&mut media);assert_eq!(media.sampled_at,Some(now));
    }
}

#[derive(Default)]
struct MediaMemory {last:Option<(NowPlaying,std::time::Instant)>}
impl MediaMemory {
    fn update(&mut self,media:&mut NowPlaying,now:std::time::Instant){
        if media.playback_type==MediaKind::Video{self.last=None;return;}
        if media.title.trim().is_empty(){
            // 会话重建时可短暂返回空值；保留窗口不刷新期限，真正退出最多延迟两秒收起。
            if let Some((old,at))=&self.last {
                if now.duration_since(*at)<=Duration::from_secs(2) && (media.source.is_empty() || media.source==old.source){
                    *media=old.clone();return;
                }
            }
            self.last=None;return;
        }
        let complete=!media.artist.trim().is_empty() && media.duration>0.0;
        if let Some((old,at))=&self.last {
            // 一路来源暂时没有 song_id（SMTC 不提供）不算换歌；两路都有且不同才是另一首。
            let same=media.source==old.source && media.title==old.title
                && (media.song_id.is_none() || old.song_id.is_none() || media.song_id==old.song_id)
                && (media.artist.trim().is_empty() || crate::lyrics::artist_set(&media.artist)==crate::lyrics::artist_set(&old.artist));
            if same && now.duration_since(*at)<=Duration::from_secs(2) {
                if media.artist.trim().is_empty(){media.artist=old.artist.clone();}
                if media.song_id.is_none(){media.song_id=old.song_id;}
                if media.duration<=0.0{media.duration=old.duration;}
                // 同一歌曲的秒数舍入波动不代表换歌，避免重置歌词和重复请求。
                if (media.duration-old.duration).abs()<=1.0{media.duration=old.duration;}
            }else if !same {self.last=None;}
        }
        if complete{self.last=Some((media.clone(),now));}
    }
}

pub struct Poller {
    browser_audio:Arc<std::sync::atomic::AtomicBool>,
    enabled:Arc<std::sync::atomic::AtomicBool>,stop:Arc<std::sync::atomic::AtomicBool>,worker:Option<std::thread::JoinHandle<()>>,
    interval_ms:Arc<std::sync::atomic::AtomicU32>,
}
/// 看着音乐页或刚点过播放控制时的采样间隔，与改版前一致。
pub const POLL_FAST:Duration=Duration::from_millis(250);
/// 岛上收起显示歌词时：换歌、暂停最多晚半秒，歌词进度由本地时钟推算，不受影响。
pub const POLL_LYRICS:Duration=Duration::from_millis(500);
/// 其他时候只需跟上歌名和播放状态。
pub const POLL_BACKGROUND:Duration=Duration::from_millis(1000);
/// 没有任何播放器在放时，按请求间隔的 4 倍再放慢，限制在 1～2 秒。
fn idle_interval(requested:u32)->u32{requested.saturating_mul(4).clamp(1000,2000)}
impl Poller {
    pub fn set_browser_audio(&self,on:bool) {
        if self.browser_audio.swap(on,std::sync::atomic::Ordering::Relaxed)!=on {
            if let Some(worker)=&self.worker {worker.thread().unpark();}
        }
    }
    pub fn store(&self,enabled:bool,order:std::sync::atomic::Ordering){self.enabled.store(enabled,order);}
    /// 调整采样间隔；变快时立即唤醒采样线程补查一次，展开音乐页或点控制按钮后马上看到最新状态。
    pub fn set_interval(&self,interval:Duration){
        let ms=interval.as_millis().clamp(50,10_000) as u32;
        let previous=self.interval_ms.swap(ms,std::sync::atomic::Ordering::Relaxed);
        if ms<previous {if let Some(worker)=&self.worker{worker.thread().unpark();}}
    }
}
impl Drop for Poller {
    fn drop(&mut self){
        self.stop.store(true,std::sync::atomic::Ordering::Release);
        if let Some(worker)=&self.worker{worker.thread().unpark();}
    }
}

/// 后台线程：刷新正在播放；持有者销毁后停止，不在界面线程等待 COM 返回。
pub fn spawn_poller(state: Shared,ctx:eframe::egui::Context)->Poller {
    let browser_audio=Arc::new(std::sync::atomic::AtomicBool::new(false));
    let browser_pref=browser_audio.clone();
    let enabled=Arc::new(std::sync::atomic::AtomicBool::new(true));
    let active=enabled.clone();
    let stop=Arc::new(std::sync::atomic::AtomicBool::new(false));let stopped=stop.clone();
    let interval_ms=Arc::new(std::sync::atomic::AtomicU32::new(POLL_FAST.as_millis() as u32));let requested=interval_ms.clone();
    let worker=crate::resources::POLLER.spawn(move || {
        let _apartment=init_winrt();
        let mut artwork=ArtworkCache::default();
        let mut playback_clock=PlaybackClock::default();
        let mut memory=MediaMemory::default();
        let mut selected_source=String::new();
        let mut volume=crate::music_volume::Reader::default();
        #[cfg(windows)]
        let mut netease=netease_playback::Reader::default();
        #[cfg(windows)]
        let mut bodian=bodian::Reader::default();
        #[cfg(windows)]
        let mut kuwo=kuwo::Reader::default();
        #[cfg(windows)]
        let mut cover_search=cover_search::CoverSearch::default();
        #[cfg(windows)]
        let mut gaps=music_gaps::Tracker::default();
        loop {
            if stopped.load(std::sync::atomic::Ordering::Acquire) || Arc::strong_count(&state)==1{break;}
            if !active.load(std::sync::atomic::Ordering::Relaxed){
                artwork.clear(false);playback_clock=PlaybackClock::default();memory=MediaMemory::default();selected_source.clear();
                remember_mode_backend("");
                #[cfg(windows)] {netease=netease_playback::Reader::default();bodian=bodian::Reader::default();kuwo=kuwo::Reader::default();}
                if let Ok(mut current)=state.lock(){if !current.title.is_empty(){*current=NowPlaying::default();ctx.request_repaint();}}
                std::thread::park_timeout(Duration::from_millis(250));continue;
            }
            let include_web=browser_pref.load(std::sync::atomic::Ordering::Relaxed);
            artwork.browser_audio=include_web;
            let system=query(&mut artwork);
            #[cfg(windows)]
            let native=netease.poll().into_iter().chain(bodian.poll()).chain(kuwo.poll()).min_by_key(media_rank);
            #[cfg(windows)]
            let native_pending=netease.pending();
            #[cfg(not(windows))]
            let native=None;
            #[cfg(not(windows))]
            let native_pending=false;
            let prefer_web=include_web && system.as_ref().is_some_and(|m|
                m.browser_audio() && (m.playing || m.source==selected_source))
                && !native.as_ref().is_some_and(|m|m.playing);
            let mut np=if prefer_web {system} else {
                choose_media_for_source(system,native,&selected_source,native_pending)
            }.unwrap_or_default();
            if np.duration>0.0 {KNOWN_DURATION_MS.store((np.duration*1000.0) as u64,std::sync::atomic::Ordering::Relaxed);}
            memory.update(&mut np,std::time::Instant::now());
            np.volume=volume.poll(&np.source);
            if !np.source.is_empty(){selected_source=np.source.clone();}
            #[cfg(windows)]
            netease.fill_artwork(&mut np);
            // 播放模式：网易云读日志/UIA，QQ 音乐读底栏按钮名（并可从岛上点菜单切换），其余客户端保持 Unknown。
            remember_mode_backend(&np.source);
            if np.source.eq_ignore_ascii_case("cloudmusic.exe") {
                #[cfg(windows)]
                netease_playback::probe_play_mode_once();
                np.play_mode=play_mode();
            } else if is_qqmusic(&np.source) {
                #[cfg(windows)]
                {
                    qqmusic_playmode::poll();
                    np.play_mode=qqmusic_playmode::current();
                }
            }
            // 播放器没给封面（缺系统缩略图、电台 / FM 等模式）时按歌名在线找一张。
            #[cfg(windows)]
            if np.artwork.is_none(){np.artwork=cover_search.fill(&np,std::time::Instant::now());}
            playback_clock.update(&mut np);
            #[cfg(windows)]
            if let Some(line)=gaps.observe(&np,std::time::Instant::now()){music_gaps::record(&line,&np.source);}
            let idle=np.title.is_empty();
            if idle {
                artwork.clear(true);
            }
            if let Ok(mut cur) = state.lock() {
                let changed=cur.title!=np.title || cur.artist!=np.artist || cur.playing!=np.playing
                    || cur.source!=np.source || cur.song_id!=np.song_id || cur.duration!=np.duration || cur.volume!=np.volume
                    // 播放模式也要算变化，否则改完界面不重绘，图标得等下次别的原因重画才更新。
                    || cur.play_mode!=np.play_mode
                    || cur.sampled_at.is_some()!=np.sampled_at.is_some()
                    || cur.artwork.as_ref().zip(np.artwork.as_ref()).map_or(cur.artwork.is_some()!=np.artwork.is_some(),|(old,new)|!Arc::ptr_eq(old,new));
                *cur = np;
                if changed{ctx.request_repaint();}
            }
            let wait=requested.load(std::sync::atomic::Ordering::Relaxed);
            #[cfg(windows)]
            let evented=artwork.events.as_ref().is_some_and(MediaEvents::active);
            #[cfg(not(windows))]
            let evented=false;
            let wait=if evented{event_interval(wait,idle,&selected_source)}else if idle{idle_interval(wait)}else{wait};
            std::thread::park_timeout(Duration::from_millis(wait.into()));
        }
    });
    Poller{enabled,stop,worker,interval_ms,browser_audio}
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(windows)]
    fn any_listen_sample(title:&str,artist:&str)->SystemSample {
        SystemSample{media:NowPlaying{source:"cn.toside.anylisten.desktop".into(),title:title.into(),
            artist:artist.into(),album:"测试专辑".into(),playing:true,duration:180.0,
            playback_type:MediaKind::Music,position:30.0,event_time_ms:Some(100),..Default::default()},raw_position:Some(30.0)}
    }

    #[cfg(windows)]
    fn observe_track(cache:&mut ArtworkCache,mut sample:SystemSample,data:Option<Vec<u8>>)->NowPlaying {
        let (key,_)=cache.prepare_track(&mut sample);
        sample.media.artwork=cache.get(key,||data);
        cache.system_result(Ok(Some(sample)),std::time::Instant::now()).unwrap()
    }

    #[cfg(windows)]
    #[test]
    fn any_listen_line_changes_keep_the_track_and_loaded_cover(){
        for first in [any_listen_sample("测试曲目","测试歌手"),any_listen_sample("测试行零","测试曲目 - 测试歌手")] {
            let mut cache=ArtworkCache::default();
            let cover=observe_track(&mut cache,first,Some(cover_bytes(eframe::egui::Color32::RED))).artwork.unwrap();
            for title in ["...","测试行一","测试行二"] {
                let current=observe_track(&mut cache,any_listen_sample(title,"测试曲目 - 测试歌手"),None);
                assert!(current.artwork.is_some_and(|image|Arc::ptr_eq(&image,&cover)));
                assert_eq!((&*current.title,&*current.artist),("测试曲目","测试歌手"));
            }
            let next=observe_track(&mut cache,any_listen_sample("...","另一首 - 测试歌手"),None);
            assert!(next.artwork.is_none());
        }
    }

    #[cfg(windows)]
    #[test]
    fn only_any_listen_can_recover_a_confirmed_artist_and_title(){
        for (source,expected) in [("ANY-LISTEN.EXE",true),("Any Listen",true),("any-listen",true),
            ("chrome.exe",false),("other.any-listen.exe",false),("QQMusic.exe",false)] {
            let mut previous=any_listen_sample("套曲 - 片段","演奏者");
            let mut current=any_listen_sample("测试行","演奏者 - 套曲 - 片段");
            previous.media.source=source.into();
            current.media.source=source.into();
            let mut cache=ArtworkCache::default();
            observe_track(&mut cache,previous,None);
            let current=observe_track(&mut cache,current,None);
            assert_eq!(current.title,if expected {"套曲 - 片段"} else {"测试行"},"{source}");
        }
        for artist in ["普通歌手","甲 - 乙 - 丙"," - 歌手","曲目 - "] {
            let previous=any_listen_sample("标题一",artist);
            let mut current=any_listen_sample("标题二",artist);
            current.restore_any_listen_track(&previous);
            assert_eq!(current.media.title,"标题二","{artist}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn any_listen_mid_song_requires_a_continuous_timeline(){
        let previous=any_listen_sample("测试行一","测试曲目 - 测试歌手");
        let mut current=any_listen_sample("测试行二","测试曲目 - 测试歌手");
        current.restore_any_listen_track(&previous);
        assert_eq!((&*current.media.title,&*current.media.artist),("测试曲目","测试歌手"));
        for case in 0..9 {
            let mut line=any_listen_sample("另一个标题","测试曲目 - 测试歌手");
            match case {
                0=>line.media.event_time_ms=Some(200),
                1=>line.raw_position=Some(0.0),
                2=>line.media.duration=210.0,
                3=>line.media.album.clear(),
                4=>line.media.playing=false,
                5=>line.media.event_time_ms=None,
                6=>line.media.source="other".into(),
                7=>line.raw_position=None,
                _=>line.media.playback_type=MediaKind::Video,
            }
            line.restore_any_listen_track(&previous);
            assert_eq!(line.media.title,"另一个标题");
        }
    }

    #[test]
    fn qqmusic_is_recognised_by_old_and_new_session_names(){
        for source in ["QQMusic.exe","qqmusic","Tencent.QQMusic"] {
            assert!(is_qqmusic(source),"{source}");
            let media=NowPlaying{title:"歌".into(),source:source.into(),playback_type:MediaKind::Music,..Default::default()};
            assert!(media.is_music(),"{source} 应按音乐处理");
        }
        for source in ["Tencent.QQ","QQMusic.exe.bak","chrome.exe"] {assert!(!is_qqmusic(source),"{source}");}
        #[cfg(windows)]
        assert_eq!(music_log::player_exe("Tencent.QQMusic"),Some("QQMusic.exe"));
    }
    #[test]
    #[cfg(windows)]
    fn resource_media_metadata_cannot_feed_unbounded_text_to_the_renderer(){
        assert!(media_text(Ok(windows::core::HSTRING::from("字".repeat(4097)))).is_none());
        assert_eq!(media_text(Ok(windows::core::HSTRING::from("正常歌名"))).as_deref(),Some("正常歌名"));
    }
    /// 控制线程全进程只允许一个，用到它的测试需要串行。
    static CONTROL_TESTS:Mutex<()>=Mutex::new(());
    /// 封面线程全进程最多两个，其中一项测试会故意把它们占满；用到封面线程的测试需要串行，否则并行时会互相抢名额而误报。
    static ARTWORK_TESTS:Mutex<()>=Mutex::new(());
    /// 上一个测试释放工作对象后，后台线程要稍后才退出并交还名额；开始前先等名额空出来。
    fn wait_lane_idle(lane:&'static crate::resources::Lane){
        let until=std::time::Instant::now()+Duration::from_secs(5);
        while lane.active()>0 && std::time::Instant::now()<until{std::thread::sleep(Duration::from_millis(5));}
        assert_eq!(lane.active(),0,"{} 名额被其他测试长期占用",lane.name);
    }

    #[test]
    fn queued_seeks_for_the_same_player_run_only_the_latest(){
        let _serial=CONTROL_TESTS.lock().unwrap_or_else(|e|e.into_inner());wait_lane_idle(&crate::resources::CONTROL);
        let (entered,started)=std::sync::mpsc::channel();let (release,wait)=std::sync::mpsc::channel::<()>();
        let handled=Arc::new(Mutex::new(Vec::new()));let log=handled.clone();
        let worker=ControlWorker::start_with(eframe::egui::Context::default(),move|command,source|{
            if command==Transport::Toggle{let _=entered.send(());let _=wait.recv();}
            log.lock().unwrap().push((command,source.to_string()));true
        }).unwrap();
        worker.submit(Transport::Toggle,"QQMusic.exe".into()).unwrap();started.recv_timeout(Duration::from_secs(2)).unwrap();
        let mut results=Vec::new();
        for (seconds,source) in [(10.0,"QQMusic.exe"),(20.0,"QQMusic.exe"),(30.0,"QQMusic.exe"),(40.0,"Spotify.exe")] {
            results.push(worker.submit(Transport::Seek(seconds),source.into()).unwrap().unwrap());
        }
        worker.submit(Transport::Next,"QQMusic.exe".into()).unwrap();
        drop(release);
        let outcomes:Vec<bool>=results.iter().map(|rx|rx.recv_timeout(Duration::from_secs(2)).unwrap()).collect();
        assert_eq!(outcomes,[false,false,true,true],"被后续跳转覆盖的请求不执行");
        let until=std::time::Instant::now()+Duration::from_secs(2);
        while handled.lock().unwrap().len()<4 && std::time::Instant::now()<until{std::thread::sleep(Duration::from_millis(5));}
        assert_eq!(*handled.lock().unwrap(),vec![(Transport::Toggle,"QQMusic.exe".into()),(Transport::Seek(30.0),"QQMusic.exe".into()),(Transport::Seek(40.0),"Spotify.exe".into()),(Transport::Next,"QQMusic.exe".into())]);
        drop(worker);
    }

    #[test]
    fn music_volume_queue_coalesces_only_the_same_players_volume_changes(){
        let _serial=CONTROL_TESTS.lock().unwrap_or_else(|e|e.into_inner());wait_lane_idle(&crate::resources::CONTROL);
        let (entered,started)=std::sync::mpsc::channel();let (release,wait)=std::sync::mpsc::channel::<()>();
        let handled=Arc::new(Mutex::new(Vec::new()));let log=handled.clone();
        let worker=ControlWorker::start_with(eframe::egui::Context::default(),move|command,source|{
            if command==Transport::Toggle{let _=entered.send(());let _=wait.recv();}
            log.lock().unwrap().push((command,source.to_string()));true
        }).unwrap();
        worker.submit(Transport::Toggle,"QQMusic.exe".into()).unwrap();started.recv_timeout(Duration::from_secs(2)).unwrap();
        let mut results=Vec::new();
        for (command,source) in [(Transport::SetVolume(10),"QQMusic.exe"),(Transport::SetVolume(20),"QQMusic.exe"),(Transport::SetVolume(30),"cloudmusic.exe"),(Transport::SetMute(true),"QQMusic.exe")]{
            results.push(worker.submit(command,source.into()).unwrap().unwrap());
        }
        drop(release);
        let outcomes:Vec<_>=results.iter().map(|rx|rx.recv_timeout(Duration::from_secs(2)).unwrap()).collect();
        assert_eq!(outcomes,[false,true,true,true]);
        assert_eq!(*handled.lock().unwrap(),vec![(Transport::Toggle,"QQMusic.exe".into()),(Transport::SetVolume(20),"QQMusic.exe".into()),(Transport::SetVolume(30),"cloudmusic.exe".into()),(Transport::SetMute(true),"QQMusic.exe".into())]);
    }

    #[test]
    fn resource_control_queue_stays_bounded_when_the_player_is_stuck(){
        let _serial=CONTROL_TESTS.lock().unwrap_or_else(|e|e.into_inner());wait_lane_idle(&crate::resources::CONTROL);
        let (entered,started)=std::sync::mpsc::channel();let (release,wait)=std::sync::mpsc::channel::<()>();
        let worker=ControlWorker::start_with(eframe::egui::Context::default(),move|_,_|{let _=entered.send(());let _=wait.recv();true}).unwrap();
        worker.submit(Transport::Next,"player".into()).unwrap();started.recv_timeout(Duration::from_secs(2)).unwrap();
        let mut admitted=0;
        for _ in 0..10_000 {if worker.submit(Transport::Next,"player".into()).is_ok(){admitted+=1;}}
        drop(worker);drop(release);
        let until=std::time::Instant::now()+Duration::from_secs(2);
        while crate::resources::CONTROL.active()>0 && std::time::Instant::now()<until{std::thread::sleep(Duration::from_millis(5));}
        assert_eq!(admitted,8,"播放器卡住时只允许有限的排队操作");assert_eq!(crate::resources::CONTROL.active(),0);
    }
    #[test]
    fn resource_poller_stops_even_when_shared_state_is_still_owned(){
        // 采样线程会建自己的封面缓存并占用封面名额。
        let _serial=ARTWORK_TESTS.lock().unwrap_or_else(|e|e.into_inner());wait_lane_idle(&crate::resources::ARTWORK);
        let state=shared();let poller=spawn_poller(state.clone(),eframe::egui::Context::default());
        poller.store(false,std::sync::atomic::Ordering::Relaxed);drop(poller);
        let until=std::time::Instant::now()+Duration::from_secs(5);
        while crate::resources::POLLER.active()>0 && std::time::Instant::now()<until{std::thread::sleep(Duration::from_millis(10));}
        assert_eq!(crate::resources::POLLER.active(),0);assert!(state.lock().is_ok());
    }
    #[test]
    #[cfg(windows)]
    fn resource_full_async_budget_prevents_starting_another_operation(){
        let permits:Vec<_>=(0..4).map(|_|crate::resources::ASYNC.acquire().unwrap()).collect();
        assert!(media_result::<bool>(||panic!("配额耗尽时不能创建 WinRT 请求")).is_none());drop(permits);
    }
    #[test]
    #[cfg(windows)]
    fn failed_media_source_does_not_block_other_players() {
        use windows::core::{Error, HRESULT};
        static LANE: crate::resources::Lane = crate::resources::Lane::new("test-media-players", 1);
        for source in ["stale.exe", "Tencent.QQMusic", ""] {
            let result = media_result_for::<bool>(&LANE, source, || Err(Error::from_hresult(HRESULT(0x80070005u32 as i32))));
            assert_eq!(result.unwrap_err().json()["Kind"], "WindowsError", "{source}");
        }
        let retry = media_result_for::<bool>(&LANE, "stale.exe", || panic!("同一播放器仍需退避"));
        assert_eq!(retry.unwrap_err().json()["Kind"], "RetryBackoff");
    }

    #[test]
    #[cfg(windows)]
    fn diagnostic_media_async_error_keeps_the_operation_and_hresult() {
        use windows::core::{Error, HRESULT};
        static TEST_LANE: crate::resources::Lane = crate::resources::Lane::new("test-media-query", 1);
        let result = media_result_in::<bool>(&TEST_LANE, || Err(Error::from_hresult(HRESULT(0x80070005u32 as i32))));
        assert_eq!(result.unwrap_err().in_operation("RequestAsync").json(), serde_json::json!({
            "Stage": "RequestAsync.Start", "Kind": "WindowsError", "HRESULT": "0x80070005"
        }));
        let retry = media_result_in::<bool>(&TEST_LANE, || panic!("退避期间不能发起请求"));
        assert_eq!(retry.unwrap_err().in_operation("RequestAsync").json(), serde_json::json!({
            "Stage": "RequestAsync.Start", "Kind": "RetryBackoff"
        }));
    }
    #[test]
    fn resource_reconnections_cannot_accumulate_blocked_artwork_workers(){
        let _serial=ARTWORK_TESTS.lock().unwrap_or_else(|e|e.into_inner());wait_lane_idle(&crate::resources::ARTWORK);
        use std::sync::{Condvar,atomic::{AtomicUsize,Ordering}};
        let gate=Arc::new((Mutex::new(false),Condvar::new()));
        let started=Arc::new(AtomicUsize::new(0));
        for _ in 0..30 {
            let mut cache=ArtworkCache::default();let gate=gate.clone();let started=started.clone();
            cache.poll("song".into(),move||{
                started.fetch_add(1,Ordering::SeqCst);
                let _released=gate.1.wait_while(gate.0.lock().unwrap(),|open|!*open).unwrap();None
            });
            std::thread::sleep(Duration::from_millis(5));
        }
        let count=started.load(Ordering::SeqCst);
        *gate.0.lock().unwrap()=true;gate.1.notify_all();
        assert!(count<=2,"反复断开和重连产生了 {count} 个阻塞封面线程");
    }
    #[test]
    fn resource_artwork_dimensions_are_checked_before_decoding(){
        let image=image::DynamicImage::new_rgba8(4097,1);
        let mut bytes=std::io::Cursor::new(Vec::new());image.write_to(&mut bytes,image::ImageFormat::Png).unwrap();
        assert!(decode_artwork(bytes.get_ref()).is_none(),"超大尺寸封面应在解码前拒绝");
    }

    #[test]
    fn cover_click_hides_only_when_the_client_is_already_in_front(){
        assert_eq!(toggle_action(true,true),WindowToggle::Hide,"已经盖在最前面：再点一下收起");
        assert_eq!(toggle_action(true,false),WindowToggle::Show,"被别的窗口挡住：先切到前面");
        assert_eq!(toggle_action(false,false),WindowToggle::Show,"收在托盘（不可见）：先显示出来");
        assert_eq!(toggle_action(false,true),WindowToggle::Show,"不可见时即使被报成前台窗口也不能再去隐藏");
    }

    /// 实机抓到的 QQ 音乐窗口（2026-11-07）：主窗口最小化收在托盘，
    /// 而 `TipWindow` 是 1440×753、带标题栏的隐藏提示窗，旧打分会把它选成主窗口。
    #[test]
    fn auxiliary_windows_never_win_the_main_window_pick(){
        let interactive=0xa6cf0000u32; // CAP | SYS | MIN | MAX | THICK | POPUP
        let tip=WindowFacts{class:"ATL:50CDEA40",title:"TipWindow",visible:false,owned:false,width:1440,height:753,style:0x04c00080,ex_style:0x100};
        assert_eq!(main_window_score(&tip),None,"提示窗不能被当成主窗口");
        let timer=WindowFacts{class:"AnimationTimerClass",title:"",visible:false,owned:false,width:1440,height:753,style:0x04cf0000,ex_style:0x100};
        assert_eq!(main_window_score(&timer),None,"全屏计时器窗也不能算");
        let queue=WindowFacts{class:"TXGuiFoundation",title:"播放队列",visible:false,owned:false,width:448,height:687,style:0x86080000,ex_style:0x80080};
        assert_eq!(main_window_score(&queue),None,"工具窗口要排除");
        let daemon=WindowFacts{class:"QQMusic_Daemon_Wnd",title:"听爸爸的话 - 周杰伦   ",visible:false,owned:false,width:0,height:0,style:0x84880000,ex_style:0x88};
        assert_eq!(main_window_score(&daemon),None,"后台守护窗不能冒充主窗口");
        let menu=WindowFacts{class:"TXGuiFoundation",title:"TXMenuWindow",visible:false,owned:false,width:14,height:14,style:0x860a0000,ex_style:0x08000080};
        assert_eq!(main_window_score(&menu),None,"弹出菜单要排除");
        let com=WindowFacts{class:"csQQMusicComApiWnd2017",title:"QQMusic_COM_WND_B2DA2B76",visible:false,owned:false,width:136,height:39,style:0x40cf0000,ex_style:0x100};
        assert_eq!(main_window_score(&com),None,"COM 通信窗要排除");
        let hidden=WindowFacts{class:"TXGuiFoundation",title:"听爸爸的话 - 周杰伦   ",visible:false,owned:false,width:160,height:28,style:interactive,ex_style:0x300};
        let score=main_window_score(&hidden).expect("收在托盘里的主窗口仍要能找到并恢复");
        assert!(score>0);
        let mut shown=hidden;shown.visible=true;shown.width=1200;shown.height=800;
        assert!(main_window_score(&shown).unwrap()>score,"可见的大主窗口优先级更高");
        let overlay=WindowFacts{class:"ATL:7AB59878",title:"",visible:true,owned:false,width:1440,height:753,style:0x84000000,ex_style:0x80};
        assert_eq!(main_window_score(&overlay),None,"没有交互样式的浮层即使可见又大也不能入选");
        let owned=WindowFacts{class:"TXGuiFoundation",title:"音量",visible:true,owned:true,width:91,height:269,style:interactive,ex_style:0x80080};
        assert_eq!(main_window_score(&owned),None,"有属主的弹出窗要排除");
        // 其它播放器的常规主窗口不能被误伤。
        let netease=WindowFacts{class:"OrpheusBrowserHost",title:"网易云音乐",visible:true,owned:false,width:1020,height:680,style:interactive,ex_style:0x100};
        assert!(main_window_score(&netease).is_some());
    }

    /// 实机校验：本机开着 QQ 音乐时，选中的必须是主窗口而不是 TipWindow。
    #[cfg(windows)]
    #[test]
    #[ignore]
    fn real_qqmusic_window_pick_is_not_the_tip_window(){
        use windows::Win32::UI::WindowsAndMessaging::{GetClassNameW,GetWindowLongW,GetWindowTextW,GWL_EXSTYLE,GWL_STYLE};
        let Some(hwnd)=find_app_window("QQMusic.exe") else {eprintln!("QQ 音乐未运行，跳过实机校验");return;};
        let mut class=[0u16;128];let class_len=unsafe{GetClassNameW(hwnd,&mut class)} as usize;
        let class=String::from_utf16_lossy(&class[..class_len.min(class.len())]);
        let mut title=[0u16;256];let title_len=unsafe{GetWindowTextW(hwnd,&mut title)} as usize;
        let title=String::from_utf16_lossy(&title[..title_len.min(title.len())]);
        eprintln!("选中的 QQ 音乐窗口: class={class} title={title}");
        assert!(!title.eq_ignore_ascii_case("TipWindow"),"不能把提示窗选成主窗口");
        assert!(main_window_score(&WindowFacts{
            class:&class,title:&title,visible:true,owned:false,width:1200,height:800,
            style:unsafe{GetWindowLongW(hwnd,GWL_STYLE)} as u32,
            ex_style:unsafe{GetWindowLongW(hwnd,GWL_EXSTYLE)} as u32,
        }).is_some());
    }

    #[cfg(windows)]
    #[test]
    fn remembered_hidden_window_only_answers_its_own_source(){
        use windows::Win32::Foundation::HWND;
        remember_hidden("cloudmusic.exe",HWND(1 as *mut core::ffi::c_void));
        assert!(take_hidden("QQMusic.exe").is_none(),"别的来源不能拿走这个句柄");
        assert!(take_hidden("cloudmusic.exe").is_none(),"句柄无效时应被丢弃");
        assert!(take_hidden("cloudmusic.exe").is_none(),"取过一次就该清空，避免下次误用");
    }

    #[test]
    fn newer_native_event_preserves_matching_system_metadata(){
        let system=NowPlaying{source:"cloudmusic.exe".into(),title:"歌曲".into(),artist:"歌手".into(),duration:120.0,event_time_ms:Some(1000),..Default::default()};
        let native=NowPlaying{artist:String::new(),duration:0.0,event_time_ms:Some(2000),playing:true,position:12.0,..system.clone()};
        for previous in ["","cloudmusic.exe"] {
            let selected=choose_media_for_source(Some(system.clone()),Some(native.clone()),previous,false).unwrap();
            assert_eq!(selected.artist,"歌手");
            assert_eq!(selected.duration,120.0);
            assert!(selected.playing);assert_eq!(selected.position,12.0);
        }
    }

    #[test]
    fn netease_timeline_survives_newer_smtc_event_and_artist_spelling(){
        let start=std::time::Instant::now();
        // 网易云的 SMTC 会话不上报时间轴：位置、时长为 0，也没有采样时刻。
        let system=NowPlaying{source:"cloudmusic.exe".into(),title:"留不住的夏天".into(),artist:"黄霄雲".into(),
            playing:true,event_time_ms:Some(9_000),..Default::default()};
        let native=NowPlaying{title:"留不住的夏天".into(),artist:"黄霄雲".into(),playing:true,
            position:98.0,duration:216.0,sampled_at:Some(start),event_time_ms:Some(1_000),song_id:Some(42),..system.clone()};
        // SMTC 事件时间更新时旧逻辑会选 system，歌词、总时长和拖动会一起失效。
        let selected=choose_media(Some(system.clone()),Some(native.clone())).unwrap();
        assert_eq!(selected.duration,216.0,"总时长必须来自本机日志");
        assert_eq!(selected.position,98.0,"播放位置必须来自本机日志");
        assert!(selected.sampled_at.is_some(),"没有采样时刻就无法连续外推、歌词不会滚动");
        assert_eq!(selected.song_id,Some(42));
        // 歌手署名写法对不上（same_song=false）但歌名一致时同样要保住时间轴。
        let mismatched=NowPlaying{artist:"黄霄雲 / 合唱".into(),..system};
        let selected=choose_media(Some(mismatched),Some(native)).unwrap();
        assert_eq!(selected.duration,216.0);
        assert!(selected.sampled_at.is_some());
    }

    #[test]
    fn netease_timeline_is_not_carried_over_to_a_different_track(){
        let start=std::time::Instant::now();
        let system=NowPlaying{source:"cloudmusic.exe".into(),title:"新歌".into(),artist:"歌手".into(),
            playing:true,event_time_ms:Some(9_000),..Default::default()};
        let native=NowPlaying{title:"旧歌".into(),artist:"歌手".into(),playing:true,
            position:200.0,duration:216.0,sampled_at:Some(start),event_time_ms:Some(1_000),..system.clone()};
        let selected=choose_media(Some(system),Some(native)).unwrap();
        assert_eq!(selected.title,"新歌");
        assert_eq!(selected.duration,0.0,"切歌瞬间不能把上一首的时长套到新歌上");
        assert!(selected.sampled_at.is_none());
    }

    #[test]
    fn unchanged_cover_does_not_start_a_worker_on_every_poll(){
        let _serial=ARTWORK_TESTS.lock().unwrap_or_else(|e|e.into_inner());wait_lane_idle(&crate::resources::ARTWORK);
        let mut cache=ArtworkCache::default();
        let now=std::time::Instant::now();
        let calls=Arc::new(std::sync::atomic::AtomicUsize::new(0));
        for _ in 0..30 {
            let calls=calls.clone();
            cache.poll_at("same-song".into(),move ||{calls.fetch_add(1,std::sync::atomic::Ordering::SeqCst);Some(cover_bytes(eframe::egui::Color32::RED))},now);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(cache.image.is_some(),"首张封面仍应及时加载");
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst),1,"同一封面不能每次刷新都创建线程和读取系统流");
    }

    #[test]
    fn stable_cover_is_rechecked_rarely_but_a_new_song_starts_fast(){
        let _serial=ARTWORK_TESTS.lock().unwrap_or_else(|e|e.into_inner());wait_lane_idle(&crate::resources::ARTWORK);
        let mut cache=ArtworkCache::default();
        let now=std::time::Instant::now();
        for _ in 0..3 {cache.get("song".into(),||Some(cover_bytes(eframe::egui::Color32::RED)));}
        assert_eq!(cache.unchanged,2);
        cache.poll_at("song".into(),||None,now);
        assert_eq!(cache.next_poll,Some(now+Duration::from_millis(2000)),"刚拿到封面时仍短间隔复查，接住迟到的真实封面");
        cache.pending=false;cache.next_poll=None;cache.get("song".into(),||Some(cover_bytes(eframe::egui::Color32::RED)));
        cache.poll_at("song".into(),||None,now);
        assert_eq!(cache.next_poll,Some(now+Duration::from_secs(30)),"连续三次相同后放慢到 30 秒");
        cache.get("song".into(),||Some(cover_bytes(eframe::egui::Color32::BLUE)));assert_eq!(cache.unchanged,0,"封面变化后恢复快速复查");
        cache.get("next".into(),||None);assert_eq!(cache.unchanged,0);assert!(cache.next_poll.is_none(),"切歌立即读取新封面");
    }

    #[test]
    fn changing_tracks_reuses_the_cover_worker_without_waiting_for_old_backoff(){
        let _serial=ARTWORK_TESTS.lock().unwrap_or_else(|e|e.into_inner());wait_lane_idle(&crate::resources::ARTWORK);
        let mut cache=ArtworkCache::default();let mut threads=std::collections::HashSet::new();
        for song in ["first","second","third"] {
            let (tx,rx)=std::sync::mpsc::channel();
            cache.poll(song.into(),move||{tx.send(std::thread::current().id()).unwrap();Some(cover_bytes(eframe::egui::Color32::BLUE))});
            threads.insert(rx.recv_timeout(Duration::from_secs(2)).expect("切歌后应立即读取新封面"));
            let start=std::time::Instant::now();
            while cache.image.is_none(){
                assert!(start.elapsed()<Duration::from_secs(2));
                std::thread::sleep(Duration::from_millis(5));cache.poll(song.into(),||None);
            }
        }
        assert_eq!(threads.len(),1,"连续切歌应复用同一个读取线程");
    }

    #[test]
    fn idle_sampling_slows_down_but_stays_within_two_seconds(){
        assert_eq!(idle_interval(POLL_FAST.as_millis() as u32),1000);
        assert_eq!(idle_interval(POLL_LYRICS.as_millis() as u32),2000);
        assert_eq!(idle_interval(POLL_BACKGROUND.as_millis() as u32),2000);
        assert_eq!(idle_interval(u32::MAX),2000);
    }

    #[cfg(windows)]
    #[test]
    fn idle_cover_reset_preserves_media_events_until_sampling_stops(){
        let mut cache=ArtworkCache{events:Some(MediaEvents::new()),key:"旧封面".into(),..Default::default()};
        cache.clear(true);
        assert!(cache.key.is_empty());
        assert!(cache.events.is_some(),"空闲时要保留事件监听，才能唤醒采样线程");
        cache.clear(false);
        assert!(cache.events.is_none(),"停用采样时应注销事件监听");
    }

    #[cfg(windows)]
    #[test]
    fn failed_event_registration_removes_preceding_tokens(){
        let removed=std::cell::RefCell::new(Vec::new());
        let register=|value|move ||Ok(EventToken{Value:value});
        let remove=|token:EventToken|{removed.borrow_mut().push(token.Value);Ok(())};
        let fail=||Err(windows::core::Error::from_hresult(windows::Win32::Foundation::E_FAIL));
        assert!(register_media_events([(&register(1),&remove),(&register(2),&remove),(&fail,&remove)]).is_err());
        assert_eq!(*removed.borrow(),[1,2]);
    }

    #[test]
    fn event_mode_slows_only_sources_that_send_system_events(){
        let fast=POLL_FAST.as_millis() as u32;
        assert_eq!(event_interval(fast,false,"QQMusic.exe"),1000,"系统会话的变化由事件唤醒，定时检查只需兜底");
        assert_eq!(event_interval(fast,false,"汽水音乐"),1000);
        for source in ["kugou","cloudmusic.exe","bodian_pc.exe","kwmusic.exe"] {
            assert_eq!(event_interval(fast,false,source),fast,"{source} 的进度靠读内存，没有事件，保持原间隔");
        }
        assert_eq!(event_interval(2000,false,"QQMusic.exe"),2000,"本来就更慢的不变快");
        assert_eq!(event_interval(fast,true,""),3000,"没在播放时播放器开始放歌也会发事件");
    }

    #[test]
    #[ignore="需要本机存在媒体会话；只读验证关闭音乐页后停止采样、重新打开后恢复"]
    fn live_media_sampling_can_be_disabled_and_resumed(){
        let state=shared();let enabled=spawn_poller(state.clone(),eframe::egui::Context::default());
        let wait=|present:bool|{
            let start=std::time::Instant::now();
            while state.lock().unwrap().title.is_empty()==present {
                assert!(start.elapsed()<Duration::from_secs(10),"媒体采样开关没有生效");
                std::thread::sleep(Duration::from_millis(100));
            }
        };
        wait(true);enabled.store(false,std::sync::atomic::Ordering::Relaxed);wait(false);
        std::thread::sleep(Duration::from_millis(500));assert!(state.lock().unwrap().title.is_empty());
        enabled.store(true,std::sync::atomic::Ordering::Relaxed);wait(true);
    }




    #[test]
    fn native_pause_and_loading_do_not_select_another_paused_player(){
        let native=NowPlaying{source:"cloudmusic.exe".into(),title:"网易云歌曲".into(),artist:"歌手".into(),..Default::default()};
        for source in ["QQMusic.exe","kugou","汽水音乐"] {
            let other=NowPlaying{source:source.into(),title:"其他歌曲".into(),artist:"歌手".into(),..Default::default()};
            assert_eq!(choose_media_for_source(Some(other.clone()),Some(native.clone()),"cloudmusic.exe",false).unwrap().source,"cloudmusic.exe","暂停后必须仍能控制原播放器");
            assert!(choose_media_for_source(Some(other.clone()),None,"cloudmusic.exe",true).is_none(),"加载期间不能把按钮指向其他播放器");
            assert_eq!(choose_media_for_source(Some(other.clone()),None,"cloudmusic.exe",false).unwrap().source,source,"退出后允许回到系统会话");
            let mut playing=other;playing.playing=true;
            assert_eq!(choose_media_for_source(Some(playing),Some(native.clone()),"cloudmusic.exe",false).unwrap().source,source,"其他客户端开始播放时应正常切换");
        }
    }

    #[test]
    fn slow_cover_does_not_block_metadata_or_replace_a_new_song(){
        let _serial=ARTWORK_TESTS.lock().unwrap_or_else(|e|e.into_inner());wait_lane_idle(&crate::resources::ARTWORK);
        let mut cache=ArtworkCache::default();
        let (release,wait)=std::sync::mpsc::channel();
        let start=std::time::Instant::now();
        let unblock=std::thread::spawn(move ||{std::thread::sleep(Duration::from_millis(150));release.send(()).unwrap();});
        assert!(cache.poll("old".into(),move ||{wait.recv().unwrap();Some(cover_bytes(eframe::egui::Color32::RED))}).is_none());
        assert!(start.elapsed()<Duration::from_millis(100),"封面读取不能阻塞歌曲刷新");
        assert!(cache.poll("new".into(),||None).is_none());
        unblock.join().unwrap();
        std::thread::sleep(Duration::from_millis(30));
        assert!(cache.poll("new".into(),||None).is_none(),"旧歌曲的迟到封面不能覆盖新歌曲");
    }

    #[test]
    fn netease_song_id_survives_a_lead_artist_only_system_session(){
        // #202：系统会话只报主艺人，网易云日志有完整署名和歌曲 ID；选系统会话时也要带上 ID，才能按 ID 取词。
        let system=NowPlaying{source:"cloudmusic.exe".into(),title:"Loop".into(),artist:"雄之助".into(),playing:true,event_time_ms:Some(2),..Default::default()};
        let native=NowPlaying{source:"cloudmusic.exe".into(),title:"Loop".into(),artist:"雄之助、WaMi".into(),playing:true,song_id:Some(1822506511),duration:185.0,event_time_ms:Some(1),..Default::default()};
        let media=choose_media(Some(system.clone()),Some(native.clone())).unwrap();
        assert_eq!((media.song_id,media.duration),(Some(1822506511),185.0));
        let other=NowPlaying{artist:"RHYM".into(),..native};
        assert_eq!(choose_media(Some(system),Some(other)).unwrap().song_id,None,"不同歌手的同名歌不能借用 ID");
    }

    #[test]
    fn native_cover_survives_a_missing_system_thumbnail(){
        let cover=Arc::new(eframe::egui::ColorImage::new([2,2],eframe::egui::Color32::BLUE));
        let native=NowPlaying{source:"cloudmusic.exe".into(),title:"歌曲".into(),artist:"歌手".into(),playing:true,artwork:Some(cover.clone()),..Default::default()};
        let mut system=native.clone();system.artwork=None;
        assert!(Arc::ptr_eq(choose_media(Some(system),Some(native)).unwrap().artwork.as_ref().expect("系统封面缺失时应保留原生封面"),&cover));
    }

    #[test]
    fn other_music_clients_keep_their_own_covers_when_netease_is_open(){
        let cover=Arc::new(eframe::egui::ColorImage::new([2,2],eframe::egui::Color32::RED));
        let native=NowPlaying{source:"cloudmusic.exe".into(),title:"网易云歌曲".into(),artist:"歌手".into(),playing:true,
            artwork:Some(Arc::new(eframe::egui::ColorImage::new([2,2],eframe::egui::Color32::BLUE))),..Default::default()};
        for source in ["SodaMusic.exe","KuGou.exe","QQMusic.exe","Spotify.exe"]{
            let system=NowPlaying{source:source.into(),title:"当前歌曲".into(),artist:"歌手".into(),playing:true,artwork:Some(cover.clone()),..Default::default()};
            let selected=choose_media(Some(system.clone()),Some(native.clone())).unwrap();
            assert_eq!(selected.source,source);assert!(Arc::ptr_eq(selected.artwork.as_ref().unwrap(),&cover));
            let mut paused=system;paused.playing=false;let mut native_paused=native.clone();native_paused.playing=false;
            assert!(Arc::ptr_eq(choose_media(Some(paused),Some(native_paused)).unwrap().artwork.as_ref().unwrap(),&cover));
            assert_eq!(choose_media(None,Some(native.clone())).unwrap().source,"cloudmusic.exe");
        }
    }

    #[test]
    fn native_music_recovers_after_the_previous_player_closes(){
        let netease=NowPlaying{source:"cloudmusic.exe".into(),title:"歌曲".into(),artist:"歌手".into(),playing:true,position:42.0,duration:240.0,..Default::default()};
        assert_eq!(choose_media(None,Some(netease.clone())).unwrap().source,"cloudmusic.exe","网易云未注册 SMTC 时仍应接回正在播放的歌曲");
        let old=NowPlaying{source:"SodaMusic.exe".into(),title:"上一首".into(),artist:"歌手".into(),..Default::default()};
        assert_eq!(choose_media(Some(old.clone()),Some(netease.clone())).unwrap().source,"cloudmusic.exe","旧客户端的暂停会话不能挡住正在播放的网易云");
        let mut current=old.clone();current.playing=true;
        assert_eq!(choose_media(Some(current),Some(netease)).unwrap().source,"SodaMusic.exe","正常播放的系统当前会话应保持优先");
        assert!(choose_media(None,None).is_none(),"播放器全部退出后不能残留歌曲");
    }

    #[test]
    fn bodian_native_metadata_is_not_merged_into_a_netease_session(){
        let system=NowPlaying{source:"cloudmusic.exe".into(),title:"同名歌曲".into(),artist:"歌手".into(),playing:true,..Default::default()};
        let native=NowPlaying{source:"bodian_pc.exe".into(),song_id:Some(123),duration:240.0,..system.clone()};
        let chosen=choose_media(Some(system.clone()),Some(native.clone())).unwrap();
        assert_eq!(chosen.source,"cloudmusic.exe");assert_eq!(chosen.song_id,None);assert_eq!(chosen.duration,0.0);
        let mut paused=system;paused.playing=false;
        assert_eq!(choose_media(Some(paused),Some(native)).unwrap().source,"bodian_pc.exe");
    }

    fn cover_bytes(color:eframe::egui::Color32)->Vec<u8> {
        let image=image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(2,2,image::Rgba(color.to_array())));
        let mut bytes=std::io::Cursor::new(Vec::new());
        image.write_to(&mut bytes,image::ImageFormat::Png).unwrap();
        bytes.into_inner()
    }

    #[test]
    fn known_music_clients_accept_missing_artist_but_not_video(){
        for source in ["kugou","QQMusic.exe","cloudmusic.exe","汽水音乐","SodaMusic.exe","Spotify.exe","kwmusic.exe","bodian_pc.exe","AppleMusic.exe","AppleInc.AppleMusicWin_nzyj5cx40ttqa!App","BillyPro.exe","BillyPro"] {
            let mut media=NowPlaying{source:source.into(),title:"歌曲".into(),playback_type:MediaKind::Music,..Default::default()};
            assert!(media.is_music(),"{source} 缺少歌手时仍应显示歌曲");
            media.playback_type=MediaKind::Video;assert!(!media.is_music());
        }
    }

    #[cfg(windows)]
    #[test]
    fn smtc_pause_and_resume_without_a_new_event_do_not_rewind_or_skip_lyrics() {
        let mut cache=ArtworkCache::default();
        let start=std::time::Instant::now();
        let mut sample=|seconds,playing,raw:f64,stamp,lag:f64,title:&str| {
            let now=start+Duration::from_secs(seconds);
            let media=NowPlaying{source:"播放器.exe".into(),title:title.into(),artist:"歌手".into(),
                playback_type:MediaKind::Music,playing,sampled_at:Some(now),event_time_ms:Some(stamp),
                position:raw+if playing{lag}else{0.0},duration:180.0,..Default::default()};
            cache.system_result(Ok(Some(SystemSample{media,raw_position:Some(raw)})),now).unwrap().position
        };
        assert_eq!(sample(0,true,10.0,100,2.0,"歌"),12.0);
        assert_eq!(sample(3,false,10.0,100,5.0,"歌"),15.0,"暂停不能回到开播位置");
        assert_eq!(sample(9,false,10.0,100,11.0,"歌"),15.0);
        assert_eq!(sample(30,true,10.0,100,32.0,"歌"),15.0,"续播不能加上暂停时长");
        assert_eq!(sample(32,true,10.0,100,34.0,"歌"),17.0);
        assert_eq!(sample(33,true,0.0,101,0.0,"歌"),0.0,"收到新事件立即服从实际位置");
        assert_eq!(sample(34,true,77.0,101,1.0,"歌"),77.0,"只更新位置也要响应跳转");
        assert_eq!(sample(35,true,77.0,101,2.0,"新歌"),79.0,"换歌另算");
    }

    #[cfg(windows)]
    #[test]
    fn smtc_clock_leaves_other_players_local_positions_and_new_events_alone() {
        let start=std::time::Instant::now();
        let media=NowPlaying{source:"来源".into(),title:"歌曲".into(),artist:"歌手".into(),
            playback_type:MediaKind::Music,playing:true,sampled_at:Some(start),event_time_ms:Some(100),
            position:12.0,duration:15.0,..Default::default()};
        let previous=SystemSample{media:media.clone(),raw_position:Some(10.0)};
        for change in 0..6 {
            let mut next=SystemSample{media:NowPlaying{position:10.0,playing:false,
                sampled_at:Some(start+Duration::from_secs(5)),..media.clone()},raw_position:Some(10.0)};
            match change {
                0=>next.media.source="别的来源".into(),
                1=>next.raw_position=None,
                2=>next.media.event_time_ms=Some(200),
                3=>next.media.event_time_ms=None,
                4=>next.media.playback_type=MediaKind::Video,
                _=>{}
            }
            next.continue_timeline(&previous);
            assert_eq!(next.media.position,if change==5 {15.0}else{10.0});
        }
    }

    #[cfg(windows)]
    #[test]
    fn transient_system_failure_is_not_the_same_as_player_exit(){
        let mut cache=ArtworkCache::default();let start=std::time::Instant::now();
        let media=NowPlaying{title:"歌".into(),source:"QQMusic.exe".into(),playback_type:MediaKind::Music,..Default::default()};
        cache.system_result(Ok(Some(SystemSample{media,raw_position:None})),start);
        assert_eq!(cache.system_result(Err(()),start+Duration::from_secs(1)).unwrap().title,"歌");
        assert!(cache.system_result(Err(()),start+Duration::from_secs(3)).is_none());
        cache.system_result(Ok(None),start+Duration::from_secs(3));
        assert!(cache.system_result(Err(()),start+Duration::from_secs(4)).is_none());
    }

    #[test]
    fn webview2_music_with_an_artist_does_not_need_an_album() {
        let mut media=NowPlaying{title:"歌曲".into(),artist:"歌手".into(),playback_type:MediaKind::Music,playing:true,..Default::default()};
        for source in ["MSEdge","msedge.exe","MSEdge.PWA","chrome.exe"] {
            media.source=source.into();
            assert_eq!(media.kind(),MediaKind::Unknown,"{source}");
        }
        media.source="MSEdgeWebView2.exe".into();
        assert!(media.is_music());
        assert!(!media.browser_audio());
        media.playback_type=MediaKind::Video;
        assert!(!media.is_music());
        media.playback_type=MediaKind::Music;
        media.artist.clear();
        assert_eq!(session_rank(&media,true),2);
    }

    #[test]
    fn browser_audio_can_outrank_a_paused_player_but_not_a_real_video_or_webview() {
        let paused=NowPlaying{source:"Spotify.exe".into(),title:"旧歌".into(),
            playback_type:MediaKind::Music,playing:false,..Default::default()};
        let mut web=NowPlaying{source:"MSEdge".into(),title:"没有专辑信息的网页音乐".into(),
            playback_type:MediaKind::Music,playing:true,..Default::default()};
        assert!(session_rank(&web,false)>media_rank(&paused));
        assert!(session_rank(&web,true)<media_rank(&paused));
        assert!(!web.is_music(),"不能把缺少元数据的网页标题当作歌词查询条件");
        web.playback_type=MediaKind::Video;
        assert!(session_rank(&web,true)>media_rank(&paused));
        web.playback_type=MediaKind::Music;
        web.source="msedgewebview2.exe".into();
        assert!(session_rank(&web,true)>media_rank(&paused));
    }
    #[test]
    fn active_music_wins_over_video_and_stale_paused_sessions(){
        let music=NowPlaying{source:"QQMusic.exe".into(),title:"歌".into(),playback_type:MediaKind::Music,playing:true,..Default::default()};
        let video=NowPlaying{source:"Chrome".into(),title:"视频".into(),playback_type:MediaKind::Video,playing:true,..Default::default()};
        let paused=NowPlaying{playing:false,..music.clone()};
        for sessions in [vec![video.clone(),paused.clone(),music.clone()],vec![paused.clone(),music.clone(),video.clone()]] {
            let selected=sessions.iter().min_by_key(|m|media_rank(m)).unwrap();assert!(selected.is_music() && selected.playing);
        }
        assert!(choose_media(Some(video),Some(paused)).unwrap().is_music());
    }

    #[test]
    fn qq_session_dropouts_and_duration_rounding_keep_one_track(){
        let start=std::time::Instant::now();let mut memory=MediaMemory::default();
        let song=NowPlaying{source:"QQMusic.exe".into(),title:"灰色的夜".into(),artist:"歌手".into(),duration:240.4,playing:true,playback_type:MediaKind::Music,..Default::default()};
        for step in 0..1440 {
            let mut sample=match step%3 {
                0=>song.clone(),
                1=>NowPlaying::default(),
                _=>NowPlaying{duration:240.6,..song.clone()},
            };
            memory.update(&mut sample,start+Duration::from_millis(step*250));
            assert_eq!(sample.title,song.title,"短暂丢失会话不能让歌词条反复收起");
            assert_eq!(sample.duration,song.duration,"时长舍入抖动不能重新取词");
        }
        let mut paused=NowPlaying{playing:false,..song.clone()};
        memory.update(&mut paused,start+Duration::from_secs(360));assert!(!paused.playing);
        let mut gone=NowPlaying::default();
        memory.update(&mut gone,start+Duration::from_secs(363));assert!(gone.title.is_empty());
        let mut next=NowPlaying{title:"下一首".into(),..song};
        memory.update(&mut next,start+Duration::from_secs(364));assert_eq!(next.title,"下一首");
    }

    #[test]
    fn metadata_gap_does_not_clear_lyrics_or_hide_loop_reset(){
        let start=std::time::Instant::now();let mut memory=MediaMemory::default();
        let full=NowPlaying{source:"QQMusic.exe".into(),title:"歌".into(),artist:"歌手".into(),duration:120.0,position:119.0,playing:true,playback_type:MediaKind::Music,..Default::default()};
        memory.update(&mut full.clone(),start);
        let mut gap=NowPlaying{artist:String::new(),duration:0.0,position:0.0,..full.clone()};
        memory.update(&mut gap,start+Duration::from_secs(1));assert_eq!(gap.artist,"歌手");assert_eq!(gap.duration,120.0);assert_eq!(gap.position,0.0);
        let mut expired=NowPlaying{artist:String::new(),duration:0.0,..full.clone()};
        memory.update(&mut expired,start+Duration::from_secs(3));assert!(expired.artist.is_empty());
        let mut other=NowPlaying{title:"另一首".into(),artist:String::new(),duration:0.0,..full};
        memory.update(&mut other,start+Duration::from_millis(1500));assert!(other.artist.is_empty());
        memory.update(&mut NowPlaying::default(),start+Duration::from_secs(4));assert!(memory.last.is_none());
    }

    #[test]
    fn netease_keeps_song_id_when_smtc_spells_artists_differently(){
        let system=NowPlaying{source:"cloudmusic.exe".into(),title:"歌曲".into(),artist:"甲 / 乙".into(),playing:true,duration:200.0,event_time_ms:Some(3000),playback_type:MediaKind::Music,..Default::default()};
        let native=NowPlaying{artist:"乙/甲".into(),song_id:Some(42),event_time_ms:Some(1000),..system.clone()};
        assert_eq!(choose_media(Some(system.clone()),Some(native)).unwrap().song_id,Some(42),"SMTC 较新时也要沿用网易云日志里的歌曲 ID");
        let start=std::time::Instant::now();let mut memory=MediaMemory::default();
        memory.update(&mut NowPlaying{song_id:Some(42),..system.clone()},start);
        let mut later=system.clone();memory.update(&mut later,start+Duration::from_millis(500));
        assert_eq!(later.song_id,Some(42),"短暂缺少 song_id 不能被当作换歌");
        let mut other=NowPlaying{song_id:Some(43),..system};memory.update(&mut other,start+Duration::from_secs(1));
        assert_eq!(other.song_id,Some(43));
    }

    #[test]
    fn netease_reconciliation_uses_event_time_not_poll_time(){
        let system=NowPlaying{source:"cloudmusic.exe".into(),title:"新歌".into(),artist:"歌手".into(),playing:true,event_time_ms:Some(2000),..Default::default()};
        let mut native=NowPlaying{title:"旧歌".into(),event_time_ms:Some(1000),..system.clone()};
        assert_eq!(choose_media(Some(system.clone()),Some(native.clone())).unwrap().title,"新歌");
        native.event_time_ms=Some(3000);native.title="最新歌曲".into();
        assert_eq!(choose_media(Some(system),Some(native)).unwrap().title,"最新歌曲");
    }

    #[test]
    fn stale_netease_metadata_does_not_replace_new_system_track(){
        let old=NowPlaying{source:"cloudmusic.exe".into(),title:"旧歌".into(),artist:"歌手".into(),..Default::default()};
        let new=NowPlaying{title:"新歌".into(),playing:true,..old.clone()};
        let result=choose_media(Some(new),Some(old)).unwrap();assert_eq!(result.title,"新歌");assert!(result.playing);
    }

    #[test]
    fn kugou_music_without_artist_is_still_a_song(){
        let mut np=NowPlaying{source:"kugou".into(),title:"想你就写信 (你说想哭就弹琴)".into(),playing:true,playback_type:MediaKind::Music,..Default::default()};
        assert!(np.is_music(),"酷狗漏报歌手不能清空正在播放的音乐");
        np.playback_type=MediaKind::Video;assert!(!np.is_music());
        np.playback_type=MediaKind::Music;np.title.clear();assert!(!np.is_music());
    }

    #[test]
    fn media_kind_checks_video_type_before_song_metadata(){
        let mut np=NowPlaying{title:"Video title".into(),artist:"Video author".into(),playback_type:MediaKind::Video,..Default::default()};
        assert_eq!(np.kind(),MediaKind::Video);
        np.playback_type=MediaKind::Music;np.title="小唐的Token的抖音 - 抖音".into();
        assert_eq!(np.kind(),MediaKind::Video,"浏览器错误上报音乐类型时仍应识别明确的视频标题");
        np.title="Movie - YouTube".into();assert_eq!(np.kind(),MediaKind::Video);
        np.title="阿拉斯加海湾".into();np.artist="蓝心羽".into();assert!(np.is_music());
        np.artist.clear();assert_eq!(np.kind(),MediaKind::Unknown,"只有页面标题不能确认是歌曲");
    }

    #[test]
    fn browser_video_authors_are_not_enough_to_identify_a_song(){
        let mut np=NowPlaying{title:"A video".into(),artist:"Video creator".into(),source:"Chrome".into(),playback_type:MediaKind::Music,..Default::default()};
        assert_eq!(np.kind(),MediaKind::Unknown);
        np.album="YouTube".into();assert_eq!(np.kind(),MediaKind::Video);
        np.title="阿拉斯加海湾".into();np.artist="蓝心羽".into();np.album="阿拉斯加海湾".into();
        assert_eq!(np.kind(),MediaKind::Music,"网易云网页版的完整歌曲元数据仍应识别为音乐");
        np.source="Spotify.exe".into();np.album.clear();assert_eq!(np.kind(),MediaKind::Music,"音乐客户端不强制要求专辑信息");
    }

    #[test]
    fn artwork_cache_retries_late_images_and_clears_on_song_change(){
        let mut cache=ArtworkCache::default();
        assert!(cache.get("first".into(),||None).is_none());
        let first=cache.get("first".into(),||Some(cover_bytes(eframe::egui::Color32::RED))).unwrap();
        let cached=cache.get("first".into(),||Some(cover_bytes(eframe::egui::Color32::RED))).unwrap();
        assert!(Arc::ptr_eq(&first,&cached));
        let missing=cache.get("first".into(),||None).unwrap();
        assert!(Arc::ptr_eq(&first,&missing),"短暂缺失时应保留当前歌曲封面");
        let invalid=cache.get("first".into(),||Some(b"invalid image".to_vec())).unwrap();
        assert!(Arc::ptr_eq(&first,&invalid),"损坏的缩略图不应清空当前有效封面");
        assert!(cache.get("second".into(),||None).is_none(),"切歌后不能保留上一首封面");
    }

    #[test]
    fn artwork_cache_replaces_a_temporary_cover_on_the_same_song(){
        let mut cache=ArtworkCache::default();
        let temporary=cache.get("song".into(),||Some(cover_bytes(eframe::egui::Color32::RED))).unwrap();
        // 网页可能先提供占位图，随后才发布真实封面。
        let actual=cache.get("song".into(),||Some(cover_bytes(eframe::egui::Color32::BLUE))).unwrap();
        assert!(!Arc::ptr_eq(&temporary,&actual),"同一首歌的真实封面到达后必须替换占位图");
        assert_eq!(actual.pixels[0],eframe::egui::Color32::BLUE);
    }

    #[test]
    fn artwork_decodes_png_jpeg_webp_and_rejects_invalid_bytes(){
        let original=image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(600,300,image::Rgb([24,120,210])));
        for format in [image::ImageFormat::Png,image::ImageFormat::Jpeg,image::ImageFormat::WebP] {
            let mut bytes=std::io::Cursor::new(Vec::new());
            original.write_to(&mut bytes,format).unwrap();
            let decoded=decode_artwork(bytes.get_ref()).unwrap();
            assert_eq!(decoded.size,[256,128]);
            assert!(decoded.pixels.iter().all(|p|p.a()==255));
        }
        assert!(decode_artwork(b"invalid image").is_none());
    }

    #[cfg(windows)]
    #[test]
    #[ignore="会连续切换当前播放器的四首歌曲，仅用于本机验收"]
    fn live_rapid_track_changes(){
        let state=shared();let _poller=spawn_poller(state.clone(),eframe::egui::Context::default());
        std::thread::sleep(Duration::from_secs(2));
        let first=state.lock().unwrap().clone();
        assert!(first.is_music() && first.playing,"请先播放音乐");
        let expected=std::env::var("DAOZAI_EXPECT_SOURCE").expect("请指定实测客户端").to_lowercase();
        assert!(first.source.to_lowercase().contains(&expected),"正在播放的客户端不符：{}",first.source);
        for _ in 0..4 {
            control(Transport::Next,&first.source);
            std::thread::sleep(Duration::from_millis(400));
        }
        let start=std::time::Instant::now();
        let mut requested=String::new();
        let mut result=None;
        let mut fetched=None;
        let mut observed=String::new();
        let mut stable_since=std::time::Instant::now();
        loop {
            let media=state.lock().unwrap().clone();
            let key=format!("{}|{}|{}|{:.0}|{:?}",media.source,media.title,media.artist,media.duration,media.song_id);
            if observed!=key {observed=key.clone();stable_since=std::time::Instant::now();}
            if media.source==first.source && media.title!=first.title && requested!=key && stable_since.elapsed()>Duration::from_secs(2) {
                requested=key;
                println!("取词：{} / {} 时长={:.0}",media.title,media.artist,media.duration);
                fetched=None;
                let (tx,rx)=std::sync::mpsc::channel();result=Some(rx);
                let song=media.clone();
                std::thread::spawn(move ||{let _=tx.send(crate::lyrics::fetch_for_source(&song.source,&song.title,&song.artist,song.duration,song.song_id));});
            }
            let native=crate::lyrics::read_native(&media.source,&media.title,&media.artist,media.duration);
            if let Some(outcome)=result.as_ref().and_then(|rx|rx.try_recv().ok()) {
                match outcome {Ok(lyrics)=>fetched=Some(lyrics),Err(error)=>println!("取词结果：{error:?}")}
            }
            let lyrics=native.or_else(||fetched.clone());
            if media.source==first.source && media.title!=first.title && stable_since.elapsed()>Duration::from_secs(2) && media.artwork.is_some() && lyrics.as_ref().is_some_and(|l|l.synced) {
                println!("连续切歌后 {:.2}s：客户端={} 歌曲={} 封面已就绪 歌词={}行",start.elapsed().as_secs_f64(),media.source,media.title,lyrics.unwrap().lines.len());
                break;
            }
            assert!(start.elapsed()<Duration::from_secs(20),"切歌后未恢复：{} cover={}",media.title,media.artwork.is_some());
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    #[cfg(windows)]
    #[test]
    #[ignore="按指定来源发送一次播放控制，仅用于本机验收"]
    fn live_client_transport(){
        let source=std::env::var("DAOZAI_CONTROL_SOURCE").unwrap();
        let cmd=match std::env::var("DAOZAI_CONTROL").unwrap().as_str(){"next"=>Transport::Next,"prev"=>Transport::Prev,"toggle"=>Transport::Toggle,_=>panic!("未知控制")};
        control(cmd,&source);
    }

    #[cfg(windows)]
    #[test]
    #[ignore="真实客户端进度跳转验收；结束后恢复位置，需要 DAOZAI_CONTROL_SOURCE"]
    fn live_client_seek(){
        use windows::Win32::{Foundation::POINT,UI::WindowsAndMessaging::{GetCursorPos,GetForegroundWindow}};
        let _apartment=init_winrt();
        let source=std::env::var("DAOZAI_CONTROL_SOURCE").unwrap();
        let manager=media_result(windows::Media::Control::GlobalSystemMediaTransportControlsSessionManager::RequestAsync).unwrap();
        let snapshot=||{
            let mut rows=Vec::new();
            for session in manager.GetSessions().unwrap(){
                if let Some(sample)=read_session(&session,&mut ArtworkCache::default()) {rows.push(sample.media);}
            }
            if let Some(media)=netease_playback::Reader::default().poll(){rows.retain(|m|!m.source.eq_ignore_ascii_case("cloudmusic.exe"));rows.push(media);}
            rows
        };
        let before=snapshot();
        let first=before.iter().find(|m|m.source.eq_ignore_ascii_case(&source)).expect("请先打开指定播放器并载入歌曲");
        println!("before {} position={:.2} playing={}",first.source,first.position,first.playing);
        let start=std::time::Instant::now();
        let foreground=unsafe{GetForegroundWindow()};let mut cursor=POINT::default();unsafe{GetCursorPos(&mut cursor).unwrap();}
        let mut success=true;
        for target in [first.duration*0.23,first.duration*0.67] {
            let ok=seek(target,&source);
            let after=snapshot();let current=after.iter().find(|m|m.source.eq_ignore_ascii_case(&source)).unwrap();
            println!("{source} target={target:.2} actual={:.2} playing={} confirmed={ok}",current.position,current.playing);
            success &= ok && current.title==first.title && current.playing==first.playing && (current.position-target).abs()<4.0;
            for other in before.iter().filter(|m|!m.source.eq_ignore_ascii_case(&source)) {
                let next=after.iter().find(|m|m.source==other.source).unwrap();
                let expected=other.position+if other.playing{start.elapsed().as_secs_f64()}else{0.0};
                success &= next.title==other.title && next.playing==other.playing && (next.position-expected).abs()<4.0;
            }
        }
        let restore=(first.position+if first.playing{start.elapsed().as_secs_f64()}else{0.0}).min(first.duration-1.0);
        let restored=seek(restore,&source);
        let mut after_cursor=POINT::default();unsafe{GetCursorPos(&mut after_cursor).unwrap();}
        println!("restore={restore:.2} confirmed={restored}; foreground_unchanged={} cursor_unchanged={}",unsafe{GetForegroundWindow()}==foreground,cursor==after_cursor);
        assert!(success && restored,"实际进度、播放状态或其他客户端状态不符合预期");
        assert_eq!(unsafe{GetForegroundWindow()},foreground,"跳转不能抢占前台");
        assert_eq!(cursor,after_cursor,"跳转不能移动系统鼠标");
    }

    #[cfg(windows)]
    #[test]
    #[ignore="需要网易云及其他播放器同时运行，验证控制不串台"]
    fn live_netease_controls_are_isolated(){
        let _apartment=init_winrt();
        let snapshot=||{
            let mgr=media_result(windows::Media::Control::GlobalSystemMediaTransportControlsSessionManager::RequestAsync).unwrap();
            let mut rows=Vec::new();
            for session in mgr.GetSessions().unwrap() {
                let source=session.SourceAppUserModelId().unwrap().to_string();
                if source.eq_ignore_ascii_case("cloudmusic.exe"){continue;}
                let props=media_result(||session.TryGetMediaPropertiesAsync()).unwrap();
                rows.push((source,props.Title().unwrap().to_string(),session.GetPlaybackInfo().unwrap().PlaybackStatus().unwrap().0));
            }
            rows.sort();rows
        };
        let mut reader=netease_playback::Reader::default();
        for command in [Transport::Next,Transport::Prev,Transport::Toggle,Transport::Toggle] {
            std::thread::sleep(Duration::from_millis(600));
            let before=reader.poll().expect("请先打开网易云并载入歌曲");
            let others=snapshot();
            let foreground=unsafe {windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow()};
            control(command,"cloudmusic.exe");
            let start=std::time::Instant::now();
            loop {
                std::thread::sleep(Duration::from_millis(100));
                assert_eq!(snapshot(),others,"网易云控制不能改变其他客户端的歌曲或播放状态");
                assert!(start.elapsed()<Duration::from_secs(8),"网易云没有响应 {command:?}");
                let Some(after)=reader.poll() else{continue;};
                let changed=match command {Transport::Toggle=>after.playing!=before.playing,_=>after.song_id!=before.song_id};
                if changed {println!("{command:?}：{} -> {}，playing={}，其他客户端未变化",before.title,after.title,after.playing);break;}
            }
            assert_eq!(unsafe {windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow()},foreground,"后台控制不能抢占焦点");
        }
    }

    #[cfg(windows)]
    #[test]
    #[ignore="暂停指定客户端之外的系统媒体会话，隔离本机播放验收"]
    fn live_pause_other_clients(){
        let _apartment=init_winrt();
        let keep=std::env::var("DAOZAI_CONTROL_SOURCE").unwrap();
        let manager=media_result(windows::Media::Control::GlobalSystemMediaTransportControlsSessionManager::RequestAsync).unwrap();
        for session in manager.GetSessions().unwrap() {
            let source=session.SourceAppUserModelId().unwrap().to_string();
            if source!=keep {
                println!("暂停 {source}: {:?}",media_result(||session.TryPauseAsync()));
            }
        }
    }

    #[cfg(windows)]
    #[test]
    #[ignore="只读诊断：连续观察 SMTC / 网易云日志 / 合并后的时间轴"]
    fn live_media_timeline_diagnostic(){
        let _apartment=init_winrt();
        let brief=|m:Option<&NowPlaying>|match m{
            Some(m)=>format!("{} pos={:.2} dur={:.2} sampled={} event={:?}",m.title,m.position,m.duration,m.sampled_at.is_some(),m.event_time_ms),
            None=>"None".into(),
        };
        for round in 0..6 {
            let mut artwork=ArtworkCache::default();
            let system=query(&mut artwork);
            let native=netease_playback::Reader::default().poll();
            let chosen=choose_media(system.clone(),native.clone());
            println!("round {round}: system[{}] native[{}] chosen[{}]",brief(system.as_ref()),brief(native.as_ref()),brief(chosen.as_ref()));
            if round==0 {
                println!("memory_timeline={:?}",netease_timeline::timeline(chosen.as_ref().is_some_and(|m|m.playing)));
                println!("mode_backend={} play_mode={:?} source={}",MODE_BACKEND.load(std::sync::atomic::Ordering::Relaxed),play_mode(),chosen.as_ref().map(|m|m.source.as_str()).unwrap_or(""));
            }
            std::thread::sleep(Duration::from_millis(400));
        }
    }

    #[cfg(windows)]
    #[test]
    #[ignore="只读诊断：复刻生产轮询链路，检查外推进度是否冻结"]
    fn live_production_timeline_keeps_moving(){
        let _apartment=init_winrt();
        let mut artwork=ArtworkCache::default();
        let mut playback_clock=PlaybackClock::default();
        let mut memory=MediaMemory::default();
        let mut selected=String::new();
        let mut netease=netease_playback::Reader::default();
        let mut first=None;
        let mut last=None;
        for round in 0..40 {
            let system=query(&mut artwork);
            let native=netease.poll();
            let pending=netease.pending();
            let mut np=choose_media_for_source(system,native,&selected,pending).unwrap_or_default();
            memory.update(&mut np,std::time::Instant::now());
            if !np.source.is_empty(){selected=np.source.clone();}
            playback_clock.update(&mut np);
            // 复刻 app::update_media 的外推：poller 采样位置 + 该采样至今经过的时间。
            let elapsed=np.sampled_at.map(|s|s.elapsed().as_secs_f64()).unwrap_or(0.0);
            let outer=np.position+elapsed;
            println!("round {round}: {} {} pos={:.2} playing={} sampled={} elapsed={:.3} outer={:.2} dur={:.2}",
                np.source,np.title,np.position,np.playing,np.sampled_at.is_some(),elapsed,outer,np.duration);
            if first.is_none(){first=Some(outer);}
            last=Some((np.position,outer,np.playing,np.duration));
            std::thread::sleep(Duration::from_millis(250));
        }
        let first_outer=first.unwrap();
        let (_,outer,playing,duration)=last.unwrap();
        assert!(playing,"实机验收要求正在播放");
        assert!(duration>0.0,"网易云的时长必须读得到，不能是 0（0 会让歌词按歌名错配版本）");
        assert!(outer>first_outer+2.0,"约 10 秒内进度必须推进，不能冻结在 {first_outer:.2} 秒（现在 {outer:.2}）");
    }

    #[cfg(windows)]
    #[test]
    #[ignore="需要读取当前系统媒体会话"]
    fn live_sessions_metadata(){
        let _apartment=init_winrt();
        let manager=windows::Media::Control::GlobalSystemMediaTransportControlsSessionManager::RequestAsync().unwrap().get().unwrap();
        for session in manager.GetSessions().unwrap() {
            let props=session.TryGetMediaPropertiesAsync().unwrap().get().unwrap();
            println!("source={} title={} artist={} type={:?} state={:?} duration={:?}",session.SourceAppUserModelId().unwrap(),props.Title().unwrap(),props.Artist().unwrap(),props.PlaybackType().ok().and_then(|kind|kind.Value().ok()),session.GetPlaybackInfo().unwrap().PlaybackStatus(),session.GetTimelineProperties().unwrap().EndTime());
        }
    }

    #[cfg(windows)]
    #[test]
    #[ignore="只读验证当前酷狗歌曲的补全信息和进度"]
    fn live_kugou_complete_timeline(){
        let _apartment=init_winrt();let mut cache=ArtworkCache::default();
        let start=std::time::Instant::now();
        let first=query(&mut cache).expect("需要正在播放的酷狗会话");
        println!("歌曲={} 歌手={} 曲长={} 进度={} 播放={} 读取耗时={:?}",first.title,first.artist,first.duration,first.position,first.playing,start.elapsed());
        assert!(first.source.eq_ignore_ascii_case("kugou") && first.is_music());
        assert!(first.duration>0.0 && first.position<=first.duration);
        if let Ok(expected)=std::env::var("DAOZAI_EXPECT_DURATION"){assert!((first.duration-expected.parse::<f64>().unwrap()).abs()<1.0);}
        std::thread::sleep(Duration::from_secs(3));
        let next=query(&mut cache).unwrap();assert_eq!(next.title,first.title);
        assert_eq!(next.duration,first.duration);
        if first.playing && next.playing {assert!(next.position>first.position+1.0,"播放进度必须递增");}
        else if !first.playing && !next.playing {assert!((next.position-first.position).abs()<0.2,"暂停不能继续计时");}
        println!("三秒后：进度={} 播放={}",next.position,next.playing);
    }

    #[cfg(windows)]
    #[test]
    #[ignore="验证酷狗实际前进、后退及跳转后歌词，需保持酷狗播放"]
    fn live_kugou_seek_changes_actual_position(){
        let _apartment=init_winrt();let mut cache=ArtworkCache::default();
        let first=query(&mut cache).unwrap();assert_eq!(first.source,"kugou");
        let foreground=unsafe{windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow()};
        for target in [15.0,42.0,6.0] {
            control(Transport::Seek(target),&first.source);
            let start=std::time::Instant::now();
            loop {
                std::thread::sleep(Duration::from_millis(100));
                let media=query(&mut cache).unwrap();
                assert_eq!(media.title,first.title);
                if (media.position-target).abs()<2.5 {
                    let lyrics=crate::lyrics::read_native(&media.source,&media.title,&media.artist,media.duration).unwrap();
                    assert!(lyrics.synced);println!("跳转 {target:.0}s，实际 {:.2}s，歌词 {} 行",media.position,lyrics.lines.len());break;
                }
                assert!(start.elapsed()<Duration::from_secs(4),"酷狗未执行跳转：目标={target}，实际={}",media.position);
            }
            assert_eq!(unsafe{windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow()},foreground,"跳转不应抢占前台");
        }
    }

    #[cfg(windows)]
    #[test]
    #[ignore="将当前酷狗歌曲跳至尾声，验证真实单曲循环后仍有原生歌词"]
    fn live_kugou_repeat_retains_lyrics(){
        let _apartment=init_winrt();let mut cache=ArtworkCache::default();
        let first=query(&mut cache).unwrap();assert_eq!(first.source,"kugou");assert!(first.playing && first.duration>5.0);
        assert!(crate::lyrics::read_native(&first.source,&first.title,&first.artist,first.duration).is_some());
        control(Transport::Seek(first.duration-3.0),&first.source);
        std::thread::sleep(Duration::from_millis(500));
        let mut previous=query(&mut cache).unwrap().position;
        println!("尾声：{} / {}，进度={previous}，曲长={}",first.title,first.artist,first.duration);
        if previous<=first.duration-5.0{println!("酷狗未接受跳转，等待歌曲自然循环");}
        let start=std::time::Instant::now();let mut wrapped=None;
        loop {
            std::thread::sleep(Duration::from_millis(250));
            let media=query(&mut cache).unwrap();
            assert_eq!((&media.title,&media.artist),(&first.title,&first.artist),"循环前后歌曲身份必须一致");
            assert_eq!(media.duration,first.duration);
            let lyrics=crate::lyrics::read_native(&media.source,&media.title,&media.artist,media.duration).expect("循环前后原生歌词不能消失");
            if media.position+1.0<previous {wrapped=Some(std::time::Instant::now());println!("已循环到开头：进度={}",media.position);}
            if wrapped.is_some_and(|at|at.elapsed()>Duration::from_secs(8)) {
                println!("第二遍：进度={}，歌词={}行，当前={:?}",media.position,lyrics.lines.len(),lyrics.index_at(media.position as f32).map(|i|&lyrics.lines[i].text));break;
            }
            previous=media.position;assert!(start.elapsed().as_secs_f64()<first.duration+30.0,"未观察到单曲循环");
        }
    }

    #[cfg(windows)]
    #[test]
    #[ignore="需要指定 DAOZAI_EXPECT_SOURCE，并在本机播放该客户端的音乐"]
    fn live_music_client_cover_lyrics_and_progress(){
        let expected=std::env::var("DAOZAI_EXPECT_SOURCE").expect("请指定实测客户端").to_lowercase();
        let state=shared();let _poller=spawn_poller(state.clone(),eframe::egui::Context::default());
        let start=std::time::Instant::now();
        let first=loop{
            let media=state.lock().unwrap().clone();
            if media.source.to_lowercase().contains(&expected) && media.playing && media.artwork.is_some(){break media;}
            assert!(start.elapsed()<Duration::from_secs(15),"客户端未就绪：source={} title={} playing={} cover={}",media.source,media.title,media.playing,media.artwork.is_some());
            std::thread::sleep(Duration::from_millis(100));
        };
        let position=|media:&NowPlaying|media.position+if media.playing{media.sampled_at.map_or(0.0,|at|at.elapsed().as_secs_f64())}else{0.0};
        let before=position(&first);
        let lyrics=crate::lyrics::fetch_for_source(&first.source,&first.title,&first.artist,first.duration,first.song_id).expect("未取得歌词");
        assert!(lyrics.synced && !lyrics.lines.is_empty(),"未取得同步歌词");
        std::thread::sleep(Duration::from_secs(4));
        let next=state.lock().unwrap().clone();let after=position(&next);
        assert_eq!((&next.source,&next.title),(&first.source,&first.title),"采样期间切歌，请重新实测");
        assert!(next.playing && after>before+2.0,"播放进度没有推进：{before:.2} -> {after:.2}");
        let cover=next.artwork.expect("播放中封面消失");
        println!("客户端={} 歌曲={} 歌手={} 封面={}x{} 歌词={}行 进度={before:.2}->{after:.2} 歌词行={:?}->{:?}",
            first.source,first.title,first.artist,cover.size[0],cover.size[1],lyrics.lines.len(),lyrics.index_at(before as f32),lyrics.index_at(after as f32));
    }

    #[cfg(windows)]
    #[test]
    #[ignore="验证指定实际客户端的切歌、暂停和恢复，不依赖在线歌词服务"]
    fn live_playback_switch_pause_progress(){
        let expected=std::env::var("DAOZAI_EXPECT_SOURCE").unwrap().to_lowercase();
        let state=shared();let _poller=spawn_poller(state.clone(),eframe::egui::Context::default());
        let wait=|predicate:&dyn Fn(&NowPlaying)->bool|{
            let start=std::time::Instant::now();loop {
                let media=state.lock().unwrap().clone();
                if media.source.to_lowercase().contains(&expected) && predicate(&media){break media;}
                assert!(start.elapsed()<Duration::from_secs(15),"客户端状态没有就绪：{} / {} playing={}",media.source,media.title,media.playing);
                std::thread::sleep(Duration::from_millis(100));
            }
        };
        let first=wait(&|m|m.is_music() && m.playing && m.artwork.is_some());
        control(Transport::Next,&first.source);
        let next=wait(&|m|m.title!=first.title && m.playing && m.artwork.is_some());
        control(Transport::Toggle,&next.source);let paused=wait(&|m|!m.playing);
        std::thread::sleep(Duration::from_millis(700));assert!(!state.lock().unwrap().playing);
        control(Transport::Toggle,&paused.source);let playing=wait(&|m|m.playing);
        let position=|m:&NowPlaying|m.position+m.sampled_at.map_or(0.0,|at|at.elapsed().as_secs_f64());
        let before=position(&playing);std::thread::sleep(Duration::from_secs(3));let after=state.lock().unwrap().clone();
        assert_eq!(after.title,playing.title);assert!(position(&after)>before+1.0);
        println!("客户端={} 切歌={} -> {} 暂停/恢复通过，进度={} -> {}，曲长={}",first.source,first.title,next.title,playing.position,after.position,after.duration);
    }

    #[cfg(windows)]
    #[test]
    #[ignore="需要当前系统有提供封面的媒体会话"]
    fn live_current_session_artwork(){
        let _apartment=init_winrt();
        let mut cache=ArtworkCache::default();
        let start=std::time::Instant::now();
        let np=loop {
            let np=query(&mut cache).expect("当前没有媒体会话");
            if np.artwork.is_some(){break np;}
            assert!(start.elapsed()<Duration::from_secs(10),"当前媒体会话没有可读封面");
            std::thread::sleep(Duration::from_millis(100));
        };
        println!("当前媒体：{} / {}；来源 {}；类型 {:?}",np.title,np.artist,np.source,np.kind());
        let cover=np.artwork.expect("当前媒体会话没有可读封面");
        println!("系统封面尺寸：{}×{}",cover.size[0],cover.size[1]);
        if let Ok(path)=std::env::var("DAOZAI_ARTWORK_PROBE") {
            let pixels:Vec<u8>=cover.pixels.iter().flat_map(|p|p.to_srgba_unmultiplied()).collect();
            image::save_buffer(path,&pixels,cover.size[0] as u32,cover.size[1] as u32,image::ColorType::Rgba8).unwrap();
        }
    }
}

#[cfg(all(test,windows))]
mod read_cost {
    use super::*;
    #[test]
    #[ignore="本机实测：每一类读取在真实环境下每轮花多少时间（只读，不改播放状态）"]
    fn live_read_cost_per_poll(){
        let _apartment=init_winrt();
        let mut artwork=ArtworkCache::default();
        let mut netease=netease_playback::Reader::default();let mut bodian=bodian::Reader::default();let mut kuwo=kuwo::Reader::default();
        let mut cost=[std::time::Duration::ZERO;4];let rounds=40;
        let mut last=None;
        for _ in 0..rounds {
            let t=std::time::Instant::now();last=query(&mut artwork);cost[0]+=t.elapsed();
            let t=std::time::Instant::now();let _=netease.poll();cost[1]+=t.elapsed();
            let t=std::time::Instant::now();let _=bodian.poll();cost[2]+=t.elapsed();
            let t=std::time::Instant::now();let _=kuwo.poll();cost[3]+=t.elapsed();
            std::thread::sleep(POLL_FAST);
        }
        let media=last.unwrap_or_default();
        println!("当前：{} · {} 时长{:.1}",media.source,media.title,media.duration);
        for (name,total) in ["系统会话(含酷狗/网易云补全)","网易云日志","波点","酷我"].iter().zip(cost){println!("{name}: 平均 {:?}/轮",total/rounds);}
    }
}
#[cfg(all(test,windows))]
#[test]
#[ignore="本机实测：一次进程快照、一次波点/酷我发现各要多久"]
fn live_discovery_cost(){
    let t=std::time::Instant::now();for _ in 0..20{let _=player_process::pids_named("bodian_pc.exe");}println!("进程快照: {:?}/次",t.elapsed()/20);
    let t=std::time::Instant::now();let n=netease_timeline::kugou_position(true);println!("酷狗进度(含首次发现): {:?} {:?}",t.elapsed(),n);
    let t=std::time::Instant::now();for _ in 0..20{let _=netease_timeline::kugou_position(true);}println!("酷狗进度: {:?}/次",t.elapsed()/20);
    let mut cache=kugou_metadata::Cache::default();
    let t=std::time::Instant::now();for _ in 0..20{let _=cache.get("x","y",false);}println!("酷狗窗口核对: {:?}/次",t.elapsed()/20);
}
#[cfg(all(test,windows))]
#[test]
#[ignore="本机实测：同时打印系统会话与各播放器本机读取的结果，以及最终选中的那一路"]
fn live_media_sources(){
    let _apartment=init_winrt();
    let mut artwork=ArtworkCache::default();let mut bodian=bodian::Reader::default();
    for _ in 0..3 {
        let system=query(&mut artwork);let native=bodian.poll();
        let show=|m:&Option<NowPlaying>|m.as_ref().map_or("无".into(),|m|format!("{} · {} - {} ID={:?} 播放{} 类型{:?}",m.source,m.title,m.artist,m.song_id,m.playing,m.playback_type));
        println!("系统会话：{}",show(&system));println!("波点本机：{}",show(&native));
        println!("最终选中：{}",show(&choose_media(system.clone(),native.clone())));
        std::thread::sleep(Duration::from_millis(800));
    }
}
