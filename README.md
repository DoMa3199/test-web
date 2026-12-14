# شات خاص v3 — Rust + WebSocket + حسابات ومنشنات وصور

نسخة مطوّرة من مشروع الشات: **دخول باسم وباسورد**، **بروفايل بصورة وايدي قابل للتغيير**، **منشن بالايدي مع تنبيه**، **إرسال صور**، **حالة الرسالة (sent / delivered / seen)**، و**واجهة** فيها المحادثات على اليمين والرسائل على اليسار.

---

## 1) التشغيل

```bash
cd private-chat
cargo run
```

افتح `http://localhost:3000`.

**من الموبايل:** نفس الـ Wi-Fi → `ipconfig` خد IPv4 → افتح `http://IP:3000` → Add to Home Screen. لو ما فتحش اسمح بمنفذ 3000 في Firewall.

> لو عندك حسابات قديمة من النسخة الأولى (بدون باسورد)، امسح `data.json` وابدأ من جديد.

---

## 2) الجديد في النسخة دي

| الميزة | الشرح |
|---|---|
| تسجيل حساب | يوزر + باسورد، الباسورد متشفّر بـ **Argon2** مش مخزن عادي |
| دخول | بيرجّع `token` جلسة بيُحفظ في `localStorage` عشان ما تكتبش الباسورد كل مرة |
| ايدي فريد | كل حساب ليه `USR-XXXXXXXX` بيظهر في البروفايل وزر نسخ |
| منشن | اكتب `@USR-...` في الرسالة → الشخص يجيه تنبيه (toast) حتى لو كان أوفلاين هيشوف badge لما يدخل |
| شاتات محفوظة | الرسائل والمنشنات في `data.json`، تاريخ المحادثة يرجع لما تفتحها |
| بروفايل | صورة تترفع من الجهاز + تغيير الايدي (مثلاً `COOL-1234`)، والكل يتحدث فوراً |
| إرسال صور | زر 🖼️ يبعت صورة كرسالة (`data:image/...`)، الحد 3MB |
| حالة الرسالة | ✓ sent (اتحفظت) / ✓✓ delivered (وصلت للمستلم) / ✓✓ زرقاء seen (انفتح الشات) |
| نسخ الايدي | زرار نسخ جنب الايدي + fallback بيشتغل حتى على HTTP في الموبايل |
| واجهة | يمين: قائمة المحادثات + بحث بالاسم/الايدي. يسار: الرسائل. مفيش خانة "إلى" |
| حالة الاتصال | نقطة خضرا جنب اسم المتصل |

---

## 3) الهيكل

```
private-chat/
├── Cargo.toml
├── src/main.rs          # السيرفر كامل
├── static/index.html    # شاشة الدخول + الواجهة الجديدة
├── static/app.js        # منطق العميل
├── static/style.css     # تصميم RTL متجاوب
├── data.json            # بيتعمل تلقائياً: حسابات، رسائل، منشنات، جلسات
└── README.md
```

---

## 4) شرح الأفكار الجديدة في Rust

### أ) تشفير الباسورد بـ Argon2
```rust
let salt = SaltString::generate(&mut OsRng);
let hash = Argon2::default().hash_password(password.as_bytes(), &salt)?.to_string();
```
ودا مش SHA عادي — Argon2 مصمّم عشان يبطّئ محاولات تخمين الباسورد (memory-hard). عند الدخول بنفكّ الـ hash ونقارن بـ `verify_password` من غير ما نخزّن الباسورد نفسه.

### ب) الجلسات (Tokens)
`POST /api/register` و `POST /api/login` بيرجّعوا `{token, username, public_id}`. الـ token مخزّن في الخريطة `sessions` داخل `data.json`، والـ WebSocket بيتفتح على `/ws/{token}` بدل ما نبعت الباسورد في الرابط.

### ج) الحفظ في `data.json`
```rust
struct Db {
    next_id: i64,
    users: Vec<UserRecord>,
    messages: Vec<MessageRecord>,
    mentions: Vec<MentionRecord>,
    sessions: HashMap<String, i64>,
}
```
كل تعديل بنعمل `db.save()` (كتابة الملف كامل بـ serde_json). مناسب للتعلّم؛ في الإنتاج تستخدم SQLite/`sqlx`.

### د) قاعدة مهمة عن الـ Mutex و الـ async
```rust
// غلط ❌ — الـ guard ماسك عبر await
let db = state.db.lock().unwrap();
tx.send(...).await;

// صح ✅ — نفك القفل في block قبل أي await
let pending = { let db = state.db.lock().unwrap(); /* نسخ البيانات */ };
tx.send(...).await;
```
`MutexGuard` مش `Send`، فلو فضل ماسك عبر نقطة `await` الـ future كلها تبقى مش `Send` والـ compiler يرفضها. ده من أكثر الأخطاء اللي بتواجه مبتدئي Rust مع async.

### هـ) توليد الايدي
```rust
format!("USR-{}", random_string(8).to_uppercase())
```
بنولّد 8 حروف عشوائية ونتأكد إنها مش مكررة في `db.users`.

### و) المنشن
`find_mentions` بيمشي على النص ويطلّع كل حاجة بعد `@`، وبعدين يبحث في قاعدة البيانات عن صاحب الايدي:
- لو متصل → نبعت `ServerMessage::Mention` فوراً (toast).
- لو مش متصل → نحفظ `MentionRecord{read:false}`، ولما يدخل نبعتله التنبيه ونزود الـ badge في قائمة الشاتات.
- فتح الشات بيرسل `read` فيخلّي الـ badge يختفي.

### ز) الواجهة
- `localStorage` بيحفظ الـ token والاسم والايدي.
- `chats` / `history` / `msg` / `mention` / `presence` / `profile` أنواع رسائل من السيرفر.
- ESLint مش موجود، بس بنعمل `escapeHtml` قبل عرض أي نص عشان ما يحصلش XSS.

---

## 5) أوامر مفيدة
```bash
cargo check    # فحص سريع
cargo fmt      # تنسيق
cargo clippy   # نصائح تحسين
```

---

## 6) خطوات تالية مقترحة
1. استبدال `data.json` بـ SQLite (`sqlx`) مع هجرات (migrations).
2. إعادة تعيين كلمة المرور / بريد إلكتروني.
3. تشفير محتوى الرسائل.end-to-end.
4. رفع المشروع على HTTPS (عشان `wss` يشتغل على الموبايل بره الـ Wi-Fi).
5. أبليكيشن Flutter Native يتصل بنفس الـ endpoint بدون تغيير السيرفر.
