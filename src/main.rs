use std::{
    collections::HashMap,
    fs,
    sync::{Arc, Mutex},
};

use argon2::{
    password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString},
    Argon2,
};
use axum::{
    extract::{
        ws::{Message as WsMessage, WebSocket, WebSocketUpgrade},
        Path, Request, State,
    },
    http::{HeaderValue, StatusCode},
    middleware::Next,
    response::{Html, IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use futures_util::{SinkExt, StreamExt};
use rand::distr::{Alphanumeric, SampleString};
use rand_core::OsRng;
use serde::{Deserialize, Serialize};
use tokio::sync::{mpsc, RwLock};
use tower_http::services::ServeDir;

const DATA_FILE: &str = "data.json";

/* -------------------------------------------------------------------------- */
/*                               قاعدة البيانات                               */
/* -------------------------------------------------------------------------- */

#[derive(Serialize, Deserialize, Clone)]
struct UserRecord {
    id: i64,
    username: String,
    password_hash: String,
    public_id: String,
    #[serde(default)]
    avatar: Option<String>, // صورة البروفايل كـ data URL
}

fn default_kind() -> String {
    "text".to_string()
}

fn default_status() -> String {
    "sent".to_string()
}

#[derive(Serialize, Deserialize, Clone)]
struct MessageRecord {
    id: i64,
    from_id: i64,
    to_id: i64,
    text: String,
    #[serde(default = "default_kind")]
    kind: String, // "text" أو "image"
    #[serde(default = "default_status")]
    status: String, // "sent" | "delivered" | "seen"
}

#[derive(Serialize, Deserialize, Clone)]
struct MentionRecord {
    id: i64,
    to_id: i64,
    from_public_id: String,
    from_username: String,
    text: String,
    read: bool,
}

#[derive(Serialize, Deserialize, Default)]
struct Db {
    next_id: i64,
    users: Vec<UserRecord>,
    messages: Vec<MessageRecord>,
    mentions: Vec<MentionRecord>,
    sessions: HashMap<String, i64>,
}

impl Db {
    fn load() -> Self {
        match fs::read_to_string(DATA_FILE) {
            Ok(s) => serde_json::from_str(&s).unwrap_or_default(),
            Err(_) => Db::default(),
        }
    }

    fn save(&self) {
        let _ = fs::write(DATA_FILE, serde_json::to_string_pretty(self).unwrap());
    }

    fn next_id(&mut self) -> i64 {
        self.next_id += 1;
        self.next_id
    }
}

struct AppState {
    db: Mutex<Db>,
    // مستخدم واحد ممكن يفتح أكتر من جلسة (موبايل + كمبيوتر)، فبنخزّن قائمة
    online: RwLock<HashMap<i64, Vec<mpsc::Sender<ServerMessage>>>>,
}

/* -------------------------------------------------------------------------- */
/*                             بروتوكول الرسائل                               */
/* -------------------------------------------------------------------------- */

#[derive(Deserialize)]
#[serde(tag = "type")]
enum ClientMessage {
    #[serde(rename = "send")]
    Send {
        to: String,
        text: String,
        #[serde(default)]
        client_id: String,
    },
    #[serde(rename = "image")]
    Image {
        to: String,
        data: String,
        #[serde(default)]
        client_id: String,
    },
    #[serde(rename = "open")]
    Open { with: String },
    #[serde(rename = "find")]
    Find { query: String },
    #[serde(rename = "read")]
    Read { with: String },
}

#[derive(Serialize, Clone)]
#[serde(tag = "type")]
enum ServerMessage {
    #[serde(rename = "msg")]
    Msg {
        id: i64,
        from: String,
        from_id: String,
        to_id: String,
        text: String,
        kind: String,
        avatar: String,
        /// true لما نبعت الرسالة لجلسة تانية لنفس الشخص المرسل (تظهر بـ "أنت")
        mine: bool,
        status: String,
    },
    #[serde(rename = "status")]
    Status {
        client_id: String,
        ids: Vec<i64>,
        status: String,
    },
    #[serde(rename = "chats")]
    Chats { list: Vec<ChatInfo> },
    #[serde(rename = "history")]
    History {
        with: String,
        messages: Vec<HistoryMessage>,
    },
    #[serde(rename = "mention")]
    Mention {
        from: String,
        from_id: String,
        text: String,
    },
    #[serde(rename = "presence")]
    Presence { online: Vec<String> },
    #[serde(rename = "profile")]
    Profile {
        username: String,
        public_id: String,
        avatar: String,
    },
    #[serde(rename = "me")]
    Me {
        username: String,
        public_id: String,
        avatar: String,
    },
    #[serde(rename = "profile_updated")]
    ProfileUpdated {
        username: String,
        public_id: String,
        avatar: String,
        old_id: String,
    },
    #[serde(rename = "system")]
    System { text: String },
    #[serde(rename = "error")]
    Error { text: String },
}

#[derive(Serialize, Clone)]
struct ChatInfo {
    username: String,
    public_id: String,
    last: String,
    unread: usize,
    last_id: i64,
    avatar: String,
}

#[derive(Serialize, Clone)]
struct HistoryMessage {
    id: i64,
    from: String,
    from_id: String,
    text: String,
    mine: bool,
    kind: String,
    avatar: String,
    status: String,
}

#[derive(Deserialize)]
struct AuthRequest {
    username: String,
    password: String,
}

#[derive(Serialize)]
struct AuthResponse {
    token: String,
    username: String,
    public_id: String,
}

#[derive(Deserialize)]
struct AvatarRequest {
    token: String,
    avatar: String, // data:image/... أو "" لحذف الصورة
}

#[derive(Deserialize)]
struct ChangeIdRequest {
    token: String,
    new_id: String,
}

/* -------------------------------------------------------------------------- */
/*                                 Helpers                                    */
/* -------------------------------------------------------------------------- */

fn bad(message: &str, code: StatusCode) -> Response {
    (code, Json(serde_json::json!({ "error": message }))).into_response()
}

fn normalize(name: &str) -> String {
    name.trim().to_lowercase()
}

fn random_string(len: usize) -> String {
    Alphanumeric.sample_string(&mut rand::rng(), len)
}

fn make_public_id(db: &Db) -> String {
    loop {
        let id = format!("USR-{}", random_string(8).to_uppercase());
        if !db.users.iter().any(|u| u.public_id == id) {
            return id;
        }
    }
}

/// بيطلّع كل الايديات اللي بعد علامة @ في النص.
fn find_mentions(text: &str) -> Vec<String> {
    let bytes = text.as_bytes();
    let mut found = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'@' {
            let mut j = i + 1;
            while j < bytes.len() && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'-') {
                j += 1;
            }
            if j > i + 1 {
                found.push(text[i + 1..j].to_string());
                i = j;
                continue;
            }
        }
        i += 1;
    }
    found
}

/// كل الشاتات اللي User شارك فيها، مع آخر رسالة وعدد المنشنات غير المقروءة.
fn compute_chats(db: &Db, my_id: i64) -> Vec<ChatInfo> {
    let mut map: HashMap<i64, ChatInfo> = HashMap::new();

    for m in db
        .messages
        .iter()
        .filter(|m| m.from_id == my_id || m.to_id == my_id)
    {
        let other_id = if m.from_id == my_id { m.to_id } else { m.from_id };
        let other = match db.users.iter().find(|u| u.id == other_id) {
            Some(u) => u,
            None => continue,
        };

        let unread = db
            .mentions
            .iter()
            .filter(|n| n.to_id == my_id && !n.read && n.from_public_id == other.public_id)
            .count();

        let entry = map.entry(other_id).or_insert(ChatInfo {
            username: other.username.clone(),
            public_id: other.public_id.clone(),
            last: String::new(),
            unread,
            last_id: 0,
            avatar: other.avatar.clone().unwrap_or_default(),
        });

        if m.id > entry.last_id {
            entry.last_id = m.id;
            entry.last = if m.kind == "image" {
                "📷 صورة".to_string()
            } else {
                m.text.clone()
            };
        }
    }

    let mut list: Vec<ChatInfo> = map.into_values().collect();
    list.sort_by(|a, b| b.last_id.cmp(&a.last_id));
    list
}

/// بيمنع المتصفح من تخزين JS/CSS في الكاش، عشان أي تعديل يوصل فوراً.
async fn no_cache(req: Request, next: Next) -> Response {
    let mut res = next.run(req).await;
    res.headers_mut()
        .insert("cache-control", HeaderValue::from_static("no-store"));
    res
}

/// كل جلسات المستخدم (جهازين مثلاً) — نسخة عشان ما نمسكش القفل عبر await.
async fn sessions_of(state: &AppState, user_id: i64) -> Vec<mpsc::Sender<ServerMessage>> {
    state.online.read().await.get(&user_id).cloned().unwrap_or_default()
}

async fn deliver(state: &AppState, user_id: i64, msg: ServerMessage) {
    for tx in sessions_of(state, user_id).await {
        let _ = tx.send(msg.clone()).await;
    }
}

/// زي deliver بس بيستبعد الجلسة اللي بعتت (عشان ما ترجعش الرسالة لصاحبها).
async fn deliver_except(
    state: &AppState,
    user_id: i64,
    msg: ServerMessage,
    except: &mpsc::Sender<ServerMessage>,
) {
    for tx in sessions_of(state, user_id).await {
        if !tx.same_channel(except) {
            let _ = tx.send(msg.clone()).await;
        }
    }
}

async fn send_chats(state: &AppState, user_id: i64, direct: Option<&mpsc::Sender<ServerMessage>>) {
    let list = {
        let db = state.db.lock().unwrap();
        compute_chats(&db, user_id)
    };
    let msg = ServerMessage::Chats { list };
    match direct {
        Some(tx) => {
            let _ = tx.send(msg).await;
        }
        None => deliver(state, user_id, msg).await,
    }
}

/// تحديث قائمة الشاتات لكل جلسات المستخدم ما عدا الجلسة اللي بعتت.
async fn send_chats_except(state: &AppState, user_id: i64, except: &mpsc::Sender<ServerMessage>) {
    let list = {
        let db = state.db.lock().unwrap();
        compute_chats(&db, user_id)
    };
    let msg = ServerMessage::Chats { list };
    for tx in sessions_of(state, user_id).await {
        if !tx.same_channel(except) {
            let _ = tx.send(msg.clone()).await;
        }
    }
}

async fn broadcast_presence(state: &AppState) {
    // لازم ناخد الـ await قبل ما نمسك Mutex بتاع قاعدة البيانات،
    // لأن MutexGuard مش Send ومينفعش يتفضل ماسك عبر نقطة await.
    let ids: Vec<i64> = state.online.read().await.keys().cloned().collect();
    let online: Vec<String> = {
        let db = state.db.lock().unwrap();
        ids.iter()
            .filter_map(|id| db.users.iter().find(|u| u.id == *id).map(|u| u.public_id.clone()))
            .collect()
    };
    let senders: Vec<_> = state
        .online
        .read()
        .await
        .values()
        .flatten()
        .cloned()
        .collect();
    for tx in senders {
        let _ = tx.send(ServerMessage::Presence {
            online: online.clone(),
        })
        .await;
    }
}

fn user_by_token(db: &Db, token: &str) -> Option<UserRecord> {
    db.sessions
        .get(token)
        .and_then(|id| db.users.iter().find(|u| u.id == *id).cloned())
}

/// الـ WebSocket بيحتفظ بنسخة قديمة من بيانات المستخدم، فبنقرأ الحالية من DB
/// عشان تغيير الايدي أو الصورة يظهر فوراً في الرسائل الجديدة.
fn current_user(state: &AppState, user: &UserRecord) -> UserRecord {
    let db = state.db.lock().unwrap();
    db.users
        .iter()
        .find(|u| u.id == user.id)
        .cloned()
        .unwrap_or_else(|| user.clone())
}

/// بعد الحفظ: sent/delivered لكل جلسات المرسل (جهازين مثلاً).
/// الـ client_id بيستخدمه الجهاز اللي بعت، والباقي بيعتمد على ids.
async fn finalize_send(
    state: &AppState,
    sender_id: i64,
    client_id: &str,
    recipient_id: i64,
    msg_id: i64,
) {
    deliver(
        state,
        sender_id,
        ServerMessage::Status {
            client_id: client_id.to_string(),
            ids: vec![msg_id],
            status: "sent".to_string(),
        },
    )
    .await;

    let online = state.online.read().await.contains_key(&recipient_id);
    if online {
        {
            let mut db = state.db.lock().unwrap();
            if let Some(m) = db.messages.iter_mut().find(|m| m.id == msg_id) {
                m.status = "delivered".to_string();
            }
            db.save();
        }
        deliver(
            state,
            sender_id,
            ServerMessage::Status {
                client_id: client_id.to_string(),
                ids: vec![msg_id],
                status: "delivered".to_string(),
            },
        )
        .await;
    }
}

/// بيخلّي رسائل الطرف التاني "مقروءة" ويعلم صاحبها (seen).
async fn mark_seen(state: &AppState, my_id: i64, partner_id: i64) {
    let ids: Vec<i64> = {
        let mut db = state.db.lock().unwrap();
        let mut ids = Vec::new();
        for m in db
            .messages
            .iter_mut()
            .filter(|m| m.from_id == partner_id && m.to_id == my_id && m.status != "seen")
        {
            m.status = "seen".to_string();
            ids.push(m.id);
        }
        if !ids.is_empty() {
            db.save();
        }
        ids
    };
    if !ids.is_empty() {
        deliver(
            state,
            partner_id,
            ServerMessage::Status {
                client_id: String::new(),
                ids,
                status: "seen".to_string(),
            },
        )
        .await;
    }
}

/// الايدي المخصص: 3-20 حرف/رقم/شرطة، بيبدأ بحرف أو رقم.
fn valid_custom_id(id: &str) -> bool {
    (3..=20).contains(&id.len())
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-')
        && !id.starts_with('-')
        && !id.ends_with('-')
}

/// إبلاغ كل المتصلين إن بروفايل حد اتغير (صورة أو ايدي).
async fn broadcast_profile(
    state: &AppState,
    username: String,
    public_id: String,
    avatar: String,
    old_id: String,
) {
    let msg = ServerMessage::ProfileUpdated {
        username,
        public_id,
        avatar,
        old_id,
    };
    let senders: Vec<_> = state.online.read().await.values().flatten().cloned().collect();
    for tx in senders {
        let _ = tx.send(msg.clone()).await;
    }
}

/* -------------------------------------------------------------------------- */
/*                              HTTP endpoints                                */
/* -------------------------------------------------------------------------- */

async fn register(State(state): State<Arc<AppState>>, Json(req): Json<AuthRequest>) -> Response {
    let username = normalize(&req.username);
    if !(3..=20).contains(&username.len())
        || !username
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_')
    {
        return bad("اسم المستخدم لازم 3-20 حرف أو رقم أو _", StatusCode::BAD_REQUEST);
    }
    if req.password.len() < 4 {
        return bad("كلمة المرور قصيرة جداً", StatusCode::BAD_REQUEST);
    }

    let salt = SaltString::generate(&mut OsRng);
    let password_hash = match Argon2::default().hash_password(req.password.as_bytes(), &salt) {
        Ok(h) => h.to_string(),
        Err(_) => return bad("خطأ في تشفير كلمة المرور", StatusCode::INTERNAL_SERVER_ERROR),
    };

    let mut db = state.db.lock().unwrap();
    if db.users.iter().any(|u| u.username == username) {
        return bad("هذا الاسم مستخدم بالفعل", StatusCode::CONFLICT);
    }

    let public_id = make_public_id(&db);
    let id = db.next_id();
    db.users.push(UserRecord {
        id,
        username: username.clone(),
        password_hash,
        public_id: public_id.clone(),
        avatar: None,
    });
    let token = random_string(32);
    db.sessions.insert(token.clone(), id);
    db.save();

    (
        StatusCode::CREATED,
        Json(AuthResponse {
            token,
            username,
            public_id,
        }),
    )
        .into_response()
}

async fn login(State(state): State<Arc<AppState>>, Json(req): Json<AuthRequest>) -> Response {
    let username = normalize(&req.username);
    let mut db = state.db.lock().unwrap();

    let user = match db.users.iter().find(|u| u.username == username).cloned() {
        Some(u) => u,
        None => return bad("الاسم أو كلمة المرور غلط", StatusCode::UNAUTHORIZED),
    };

    let parsed = match PasswordHash::new(&user.password_hash) {
        Ok(p) => p,
        Err(_) => return bad("بيانات الحساب تالفة", StatusCode::INTERNAL_SERVER_ERROR),
    };
    if Argon2::default()
        .verify_password(req.password.as_bytes(), &parsed)
        .is_err()
    {
        return bad("الاسم أو كلمة المرور غلط", StatusCode::UNAUTHORIZED);
    }

    let token = random_string(32);
    db.sessions.insert(token.clone(), user.id);
    db.save();

    (
        StatusCode::OK,
        Json(AuthResponse {
            token,
            username: user.username,
            public_id: user.public_id,
        }),
    )
        .into_response()
}

/// رفع/تغيير صورة البروفايل (data URL).
async fn set_avatar(State(state): State<Arc<AppState>>, Json(req): Json<AvatarRequest>) -> Response {
    if !req.avatar.is_empty()
        && (!req.avatar.starts_with("data:image/") || req.avatar.len() > 4_000_000)
    {
        return bad("الصورة غير صالحة أو كبيرة جداً (الحد 3MB)", StatusCode::BAD_REQUEST);
    }

    let user = {
        let db = state.db.lock().unwrap();
        match user_by_token(&db, &req.token) {
            Some(u) => u,
            None => return bad("جلسة غير صالحة", StatusCode::UNAUTHORIZED),
        }
    };

    {
        let mut db = state.db.lock().unwrap();
        if let Some(u) = db.users.iter_mut().find(|u| u.id == user.id) {
            u.avatar = if req.avatar.is_empty() {
                None
            } else {
                Some(req.avatar.clone())
            };
        }
        db.save();
    }

    broadcast_profile(
        &state,
        user.username,
        user.public_id.clone(),
        req.avatar.clone(),
        user.public_id,
    )
    .await;

    (StatusCode::OK, Json(serde_json::json!({ "ok": true }))).into_response()
}

/// تغيير الايدي العام للمستخدم.
async fn change_id(State(state): State<Arc<AppState>>, Json(req): Json<ChangeIdRequest>) -> Response {
    let new_id = req.new_id.trim().to_uppercase();
    if !valid_custom_id(&new_id) {
        return bad("الايدي لازم 3-20 حرف أو رقم أو -", StatusCode::BAD_REQUEST);
    }

    let user = {
        let db = state.db.lock().unwrap();
        match user_by_token(&db, &req.token) {
            Some(u) => u,
            None => return bad("جلسة غير صالحة", StatusCode::UNAUTHORIZED),
        }
    };
    if user.public_id == new_id {
        return (StatusCode::OK, Json(serde_json::json!({ "ok": true }))).into_response();
    }

    {
        let mut db = state.db.lock().unwrap();
        if db.users.iter().any(|u| u.public_id == new_id) {
            return bad("الايدي ده مستخدم من قبل", StatusCode::CONFLICT);
        }
        if let Some(u) = db.users.iter_mut().find(|u| u.id == user.id) {
            u.public_id = new_id.clone();
        }
        // نحدّث المنشنات القديمة عشان الـ badge يفضل شغال
        for n in db.mentions.iter_mut().filter(|n| n.from_public_id == user.public_id) {
            n.from_public_id = new_id.clone();
        }
        db.save();
    }

    broadcast_profile(
        &state,
        user.username,
        new_id.clone(),
        user.avatar.unwrap_or_default(),
        user.public_id,
    )
    .await;

    (StatusCode::OK, Json(serde_json::json!({ "ok": true, "public_id": new_id }))).into_response()
}

/* -------------------------------------------------------------------------- */
/*                                 WebSocket                                  */
/* -------------------------------------------------------------------------- */

async fn ws_handler(
    ws: WebSocketUpgrade,
    Path(token): Path<String>,
    State(state): State<Arc<AppState>>,
) -> Response {
    let user = {
        let db = state.db.lock().unwrap();
        db.sessions
            .get(&token)
            .and_then(|id| db.users.iter().find(|u| u.id == *id).cloned())
    };

    match user {
        Some(u) => ws.on_upgrade(move |socket| handle_socket(socket, u, state)),
        None => StatusCode::UNAUTHORIZED.into_response(),
    }
}

async fn handle_socket(socket: WebSocket, user: UserRecord, state: Arc<AppState>) {
    let (mut sink, mut stream) = socket.split();
    let (tx, mut rx) = mpsc::channel::<ServerMessage>(100);

    // التسجيل في قائمة المتصلين (نفس المستخدم ممكن يكون فاتح من أكتر من جهاز)
    state
        .online
        .write()
        .await
        .entry(user.id)
        .or_default()
        .push(tx.clone());
    broadcast_presence(&state).await;
    send_chats(&state, user.id, Some(&tx)).await;
    let _ = tx
        .send(ServerMessage::System {
            text: format!("أهلاً {} — ايديك: {}", user.username, user.public_id),
        })
        .await;
    let _ = tx
        .send(ServerMessage::Me {
            username: user.username.clone(),
            public_id: user.public_id.clone(),
            avatar: user.avatar.clone().unwrap_or_default(),
        })
        .await;

    // تنبيهات المنشن اللي فاتت وهو أوفلاين
    let pending: Vec<MentionRecord> = {
        let db = state.db.lock().unwrap();
        db.mentions
            .iter()
            .filter(|n| n.to_id == user.id && !n.read)
            .cloned()
            .collect()
    }; // القفل اتحرر هنا قبل أي await
    for n in pending {
        let _ = tx
            .send(ServerMessage::Mention {
                from: n.from_username,
                from_id: n.from_public_id,
                text: n.text,
            })
            .await;
    }

    // مهمة الكتابة المستقلة
    let writer = tokio::spawn(async move {
        while let Some(msg) = rx.recv().await {
            let payload = serde_json::to_string(&msg).unwrap();
            if sink.send(WsMessage::Text(payload.into())).await.is_err() {
                break;
            }
        }
    });

    // حلقة القراءة
    while let Some(result) = stream.next().await {
        let msg = match result {
            Ok(m) => m,
            Err(_) => break,
        };

        let text = match msg {
            WsMessage::Text(t) => t,
            WsMessage::Close(_) => break,
            _ => continue,
        };

        let client_msg = match serde_json::from_str::<ClientMessage>(&text) {
            Ok(m) => m,
            Err(_) => continue,
        };

        match client_msg {
            ClientMessage::Send {
                to,
                text,
                client_id,
            } => {
                if text.trim().is_empty() {
                    continue;
                }
                let me = current_user(&state, &user);

                let recipient = {
                    let db = state.db.lock().unwrap();
                    db.users.iter().find(|u| u.public_id == to).cloned()
                };
                let recipient = match recipient {
                    Some(r) => r,
                    None => {
                        let _ = tx
                            .send(ServerMessage::Error {
                                text: format!("مفيش مستخدم بالايدي: {}", to),
                            })
                            .await;
                        continue;
                    }
                };

                let id;
                {
                    let mut db = state.db.lock().unwrap();
                    id = db.next_id();
                    db.messages.push(MessageRecord {
                        id,
                        from_id: user.id,
                        to_id: recipient.id,
                        text: text.clone(),
                        kind: "text".to_string(),
                        status: "sent".to_string(),
                    });
                    db.save();
                }
                finalize_send(&state, user.id, &client_id, recipient.id, id).await;
                let final_status = {
                    let db = state.db.lock().unwrap();
                    db.messages
                        .iter()
                        .find(|m| m.id == id)
                        .map(|m| m.status.clone())
                        .unwrap_or_else(|| "sent".to_string())
                };

                // للمستلم: رسالة واردة عادية
                deliver(
                    &state,
                    recipient.id,
                    ServerMessage::Msg {
                        id,
                        from: me.username.clone(),
                        from_id: me.public_id.clone(),
                        to_id: recipient.public_id.clone(),
                        text: text.clone(),
                        kind: "text".to_string(),
                        avatar: me.avatar.clone().unwrap_or_default(),
                        mine: false,
                        status: final_status.clone(),
                    },
                )
                .await;
                // لجلسات تانية لنفس المرسل (موبايل + كمبيوتر): تظهر بـ "أنت" فوراً
                deliver_except(
                    &state,
                    user.id,
                    ServerMessage::Msg {
                        id,
                        from: me.username.clone(),
                        from_id: me.public_id.clone(),
                        to_id: recipient.public_id.clone(),
                        text: text.clone(),
                        kind: "text".to_string(),
                        avatar: me.avatar.clone().unwrap_or_default(),
                        mine: true,
                        status: final_status.clone(),
                    },
                    &tx,
                )
                .await;
                send_chats(&state, user.id, Some(&tx)).await;
                send_chats_except(&state, user.id, &tx).await;
                send_chats(&state, recipient.id, None).await;

                // المنشنات
                for mention in find_mentions(&text) {
                    if mention == me.public_id {
                        continue;
                    }
                    let mentioned = {
                        let db = state.db.lock().unwrap();
                        db.users.iter().find(|u| u.public_id == mention).cloned()
                    };
                    if let Some(m) = mentioned {
                        {
                            let mut db = state.db.lock().unwrap();
                            let id = db.next_id();
                            db.mentions.push(MentionRecord {
                                id,
                                to_id: m.id,
                                from_public_id: me.public_id.clone(),
                                from_username: me.username.clone(),
                                text: text.clone(),
                                read: false,
                            });
                            db.save();
                        }
                        deliver(
                            &state,
                            m.id,
                            ServerMessage::Mention {
                                from: me.username.clone(),
                                from_id: me.public_id.clone(),
                                text: text.clone(),
                            },
                        )
                        .await;
                        send_chats(&state, m.id, None).await;
                    }
                }
            }

            ClientMessage::Image {
                to,
                data,
                client_id,
            } => {
                if !data.starts_with("data:image/") || data.len() > 4_000_000 {
                    let _ = tx
                        .send(ServerMessage::Error {
                            text: "الصورة غير صالحة أو كبيرة جداً (الحد 3MB)".to_string(),
                        })
                        .await;
                    continue;
                }
                let me = current_user(&state, &user);

                let recipient = {
                    let db = state.db.lock().unwrap();
                    db.users.iter().find(|u| u.public_id == to).cloned()
                };
                let recipient = match recipient {
                    Some(r) => r,
                    None => {
                        let _ = tx
                            .send(ServerMessage::Error {
                                text: format!("مفيش مستخدم بالايدي: {}", to),
                            })
                            .await;
                        continue;
                    }
                };

                let id;
                {
                    let mut db = state.db.lock().unwrap();
                    id = db.next_id();
                    db.messages.push(MessageRecord {
                        id,
                        from_id: user.id,
                        to_id: recipient.id,
                        text: data.clone(),
                        kind: "image".to_string(),
                        status: "sent".to_string(),
                    });
                    db.save();
                }
                finalize_send(&state, user.id, &client_id, recipient.id, id).await;
                let final_status = {
                    let db = state.db.lock().unwrap();
                    db.messages
                        .iter()
                        .find(|m| m.id == id)
                        .map(|m| m.status.clone())
                        .unwrap_or_else(|| "sent".to_string())
                };

                deliver(
                    &state,
                    recipient.id,
                    ServerMessage::Msg {
                        id,
                        from: me.username.clone(),
                        from_id: me.public_id.clone(),
                        to_id: recipient.public_id.clone(),
                        text: data.clone(),
                        kind: "image".to_string(),
                        avatar: me.avatar.clone().unwrap_or_default(),
                        mine: false,
                        status: final_status.clone(),
                    },
                )
                .await;
                deliver_except(
                    &state,
                    user.id,
                    ServerMessage::Msg {
                        id,
                        from: me.username.clone(),
                        from_id: me.public_id.clone(),
                        to_id: recipient.public_id.clone(),
                        text: data,
                        kind: "image".to_string(),
                        avatar: me.avatar.clone().unwrap_or_default(),
                        mine: true,
                        status: final_status.clone(),
                    },
                    &tx,
                )
                .await;
                send_chats(&state, user.id, Some(&tx)).await;
                send_chats_except(&state, user.id, &tx).await;
                send_chats(&state, recipient.id, None).await;
            }

            ClientMessage::Open { with } => {
                let me = current_user(&state, &user);
                let history = {
                    let db = state.db.lock().unwrap();
                    let other = db.users.iter().find(|u| u.public_id == with).cloned();
                    match other {
                        Some(o) => db
                            .messages
                            .iter()
                            .filter(|m| {
                                (m.from_id == user.id && m.to_id == o.id)
                                    || (m.from_id == o.id && m.to_id == user.id)
                            })
                            .map(|m| HistoryMessage {
                                id: m.id,
                                from: if m.from_id == user.id {
                                    me.username.clone()
                                } else {
                                    o.username.clone()
                                },
                                from_id: if m.from_id == user.id {
                                    me.public_id.clone()
                                } else {
                                    o.public_id.clone()
                                },
                                text: m.text.clone(),
                                mine: m.from_id == user.id,
                                kind: m.kind.clone(),
                                avatar: if m.from_id == user.id {
                                    me.avatar.clone().unwrap_or_default()
                                } else {
                                    o.avatar.clone().unwrap_or_default()
                                },
                                status: m.status.clone(),
                            })
                            .collect(),
                        None => Vec::new(),
                    }
                };
                let _ = tx
                    .send(ServerMessage::History {
                        with: with.clone(),
                        messages: history,
                    })
                    .await;

                // فتح الشات يعني إن رسائل الطرف التاني اترأت
                let partner_id = {
                    let db = state.db.lock().unwrap();
                    db.users.iter().find(|u| u.public_id == with).map(|u| u.id)
                };
                if let Some(pid) = partner_id {
                    mark_seen(&state, user.id, pid).await;
                }
            }

            ClientMessage::Find { query } => {
                let profile = {
                    let db = state.db.lock().unwrap();
                    let q = query.trim().to_lowercase();
                    db.users
                        .iter()
                        .find(|u| u.public_id.to_lowercase() == q || u.username == q)
                        .map(|u| {
                            (
                                u.username.clone(),
                                u.public_id.clone(),
                                u.avatar.clone().unwrap_or_default(),
                            )
                        })
                };
                match profile {
                    Some((username, public_id, avatar)) => {
                        let _ = tx
                            .send(ServerMessage::Profile {
                                username,
                                public_id,
                                avatar,
                            })
                            .await;
                    }
                    None => {
                        let _ = tx
                            .send(ServerMessage::Error {
                                text: "مفيش مستخدم بهذا الاسم أو الايدي".to_string(),
                            })
                            .await;
                    }
                }
            }

            ClientMessage::Read { with } => {
                let partner_id = {
                    let mut db = state.db.lock().unwrap();
                    for n in db
                        .mentions
                        .iter_mut()
                        .filter(|n| n.to_id == user.id && n.from_public_id == with)
                    {
                        n.read = true;
                    }
                    db.save();
                    db.users.iter().find(|u| u.public_id == with).map(|u| u.id)
                };
                if let Some(pid) = partner_id {
                    mark_seen(&state, user.id, pid).await;
                }
                send_chats(&state, user.id, Some(&tx)).await;
            }
        }
    }

    // التنظيف عند الخروج — نشيل الجلسة دي بس مش كل جلسات المستخدم
    writer.abort();
    {
        let mut online = state.online.write().await;
        if let Some(list) = online.get_mut(&user.id) {
            list.retain(|s| !s.same_channel(&tx));
            if list.is_empty() {
                online.remove(&user.id);
            }
        }
    }
    broadcast_presence(&state).await;
}

/* -------------------------------------------------------------------------- */
/*                                   Main                                     */
/* -------------------------------------------------------------------------- */

#[tokio::main]
async fn main() {
    let state = Arc::new(AppState {
        db: Mutex::new(Db::load()),
        online: RwLock::new(HashMap::new()),
    });

    let app = Router::new()
        .route("/", get(|| async { Html(include_str!("../static/index.html")) }))
        .route("/api/register", post(register))
        .route("/api/login", post(login))
        .route("/api/avatar", post(set_avatar))
        .route("/api/change_id", post(change_id))
        .route("/ws/{token}", get(ws_handler))
        .nest_service("/static", ServeDir::new("static"))
        .layer(axum::middleware::from_fn(no_cache))
        .with_state(state);

    let listener = tokio::net::TcpListener::bind("0.0.0.0:3000")
        .await
        .expect("مش قادر أفتح المنفذ 3000");

    println!("السيرفر شغال على http://localhost:3000");
    println!("من الموبايل: http://<ip-الكمبيوتر>:3000");

    axum::serve(listener, app).await.unwrap();
}
