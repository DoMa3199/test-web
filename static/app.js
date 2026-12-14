let token = localStorage.getItem("chat_token") || "";
let me = localStorage.getItem("chat_me") || "";
let myId = localStorage.getItem("chat_id") || "";
let myAvatar = "";
let ws = null;
let chats = [];
let activeWith = "";
let activeName = "";
let activeAvatar = "";
let online = new Set();
let profileTarget = null;
let pendingOpenId = "";
let registerMode = false;
let msgCounter = 0;

const $ = (id) => document.getElementById(id);

$("tabLogin").onclick = () => setMode(false);
$("tabRegister").onclick = () => setMode(true);

function setMode(reg) {
  registerMode = reg;
  $("tabLogin").classList.toggle("active", !reg);
  $("tabRegister").classList.toggle("active", reg);
  $("authBtn").textContent = reg ? "إنشاء حساب" : "دخول";
  $("authError").textContent = "";
  $("registered").classList.add("hidden");
}

$("authBtn").onclick = doAuth;
$("authPass").addEventListener("keydown", (e) => {
  if (e.key === "Enter") doAuth();
});

async function doAuth() {
  const username = $("authUser").value.trim();
  const password = $("authPass").value;
  $("authError").textContent = "";
  if (!username || !password) {
    $("authError").textContent = "اكتب الاسم والباسورد";
    return;
  }
  try {
    const res = await fetch(registerMode ? "/api/register" : "/api/login", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ username, password }),
    });
    const data = await res.json();
    if (!res.ok) {
      $("authError").textContent = data.error || "خطأ";
      return;
    }
    token = data.token;
    me = data.username;
    myId = data.public_id;
    localStorage.setItem("chat_token", token);
    localStorage.setItem("chat_me", me);
    localStorage.setItem("chat_id", myId);

    if (registerMode) {
      $("newId").textContent = myId;
      $("registered").classList.remove("hidden");
      setTimeout(connect, 900);
    } else {
      connect();
    }
  } catch (e) {
    $("authError").textContent = "السيرفر مش شغال";
  }
}

if (token) connect();

/* ------------------- الاتصال ------------------- */
function connect() {
  if (ws && ws.readyState <= WebSocket.OPEN) return;
  const proto = location.protocol === "https:" ? "wss" : "ws";
  ws = new WebSocket(`${proto}://${location.host}/ws/${encodeURIComponent(token)}`);

  ws.onopen = () => {
    $("auth").classList.add("hidden");
    $("app").classList.remove("hidden");
    $("meName").textContent = `أنت: ${me}`;
    $("myIdChip").textContent = myId;
  };
  ws.onmessage = (e) => handle(JSON.parse(e.data));
  ws.onclose = () => {
    toast("انقطع الاتصال");
    $("app").classList.add("hidden");
    $("auth").classList.remove("hidden");
  };
  ws.onerror = () => toast("خطأ في الاتصال");
}

function send(obj) {
  if (ws && ws.readyState === WebSocket.OPEN) ws.send(JSON.stringify(obj));
}

/* ------------------- الاستقبال ------------------- */
function handle(m) {
  switch (m.type) {
    case "chats":
      chats = m.list;
      renderChats();
      break;
    case "history":
      renderHistory(m.messages);
      break;
    case "msg":
      if (m.mine) {
        // رسالة بعتها من جلسة تانية لنفس الحساب — تظهر فوراً في الشات المفتوح
        if (m.to_id === activeWith) {
          addMsg(m.text, true, me, m.kind, m.avatar, "", m.status || "sent", m.id);
        }
      } else if (m.from_id === activeWith) {
        addMsg(m.text, false, m.from, m.kind, m.avatar, "", "", m.id);
        send({ type: "read", with: m.from_id });
      } else {
        toast(`رسالة من ${m.from}`);
      }
      break;
    case "status":
      applyStatus(m);
      break;
    case "mention":
      toast(`🔔 منشن من ${m.from}`);
      highlightChat(m.from_id);
      break;
    case "presence":
      online = new Set(m.online);
      renderChats();
      break;
    case "me":
      myId = m.public_id;
      myAvatar = m.avatar || "";
      localStorage.setItem("chat_id", myId);
      $("myIdChip").textContent = myId;
      updateMyAvatar();
      break;
    case "profile_updated":
      applyProfileUpdate(m);
      break;
    case "profile":
      showProfile(m.username, m.public_id, true, m.avatar);
      break;
    case "system":
      addSystem(m.text);
      break;
    case "error":
      pendingOpenId = "";
      toast("⚠ " + m.text);
      break;
  }
}

function applyStatus(m) {
  (m.ids || []).forEach((id) => {
    const el = document.querySelector(`[data-server-id="${id}"]`);
    if (el) setTick(el, m.status);
  });
  if (m.client_id) {
    const el = document.querySelector(`[data-cid="${CSS.escape(m.client_id)}"]`);
    if (el) {
      el.dataset.serverId = m.ids[0];
      setTick(el, m.status);
    }
  }
}

function setTick(el, status) {
  const tick = el.querySelector(".ticks");
  if (!tick) return;
  tick.textContent = status === "sent" ? "✓" : "✓✓";
  tick.className = "ticks";
  if (status === "seen") tick.classList.add("seen");
  else if (status === "delivered") tick.classList.add("delivered");
}

function applyProfileUpdate(m) {
  if (m.old_id === myId || m.public_id === myId) {
    myId = m.public_id;
    myAvatar = m.avatar || "";
    localStorage.setItem("chat_id", myId);
    $("myIdChip").textContent = myId;
    updateMyAvatar();
  }
  let changed = false;
  chats.forEach((c) => {
    if (c.public_id === m.old_id || c.public_id === m.public_id) {
      c.public_id = m.public_id;
      c.username = m.username;
      c.avatar = m.avatar;
      changed = true;
    }
  });
  if (activeWith === m.old_id || activeWith === m.public_id) {
    activeWith = m.public_id;
    activeName = m.username;
    activeAvatar = m.avatar || "";
    $("convName").textContent = m.username;
    $("convId").textContent = m.public_id;
    setConvAvatar();
  }
  if (profileTarget && (profileTarget.id === m.old_id || profileTarget.id === m.public_id)) {
    profileTarget = { name: m.username, id: m.public_id, avatar: m.avatar };
    $("pId").textContent = m.public_id;
    $("pName").textContent = m.username;
    if (m.avatar) {
      $("pAvatar").src = m.avatar;
      $("pAvatar").classList.remove("hidden");
    }
  }
  if (changed) renderChats();
}

/* ------------------- القائمة والرسائل ------------------- */
function avatarEl(src, name, cls) {
  const a = document.createElement("span");
  a.className = "avatar " + cls;
  if (src) {
    a.style.backgroundImage = `url("${src}")`;
  } else {
    a.textContent = (name || "?").slice(0, 1).toUpperCase();
  }
  return a;
}

function renderChats() {
  const ul = $("chatList");
  ul.innerHTML = "";
  if (!chats.length) {
    const li = document.createElement("li");
    li.className = "empty";
    li.textContent = "لسه مفيش محادثات — ابدأ واحدة بالزر + أو بالبحث";
    ul.appendChild(li);
    return;
  }
  chats.forEach((c) => {
    const li = document.createElement("li");
    li.className = "chat-item" + (c.public_id === activeWith ? " active" : "");
    li.dataset.id = c.public_id;
    const av = avatarEl(c.avatar, c.username, "small");
    const info = document.createElement("div");
    info.className = "chat-info";
    const top = document.createElement("div");
    top.className = "chat-top";
    const name = document.createElement("b");
    name.textContent = c.username;
    top.appendChild(name);
    const dot = document.createElement("span");
    dot.className = "dot" + (online.has(c.public_id) ? " on" : "");
    top.appendChild(dot);
    if (c.unread > 0) {
      const badge = document.createElement("span");
      badge.className = "badge";
      badge.textContent = c.unread;
      top.appendChild(badge);
    }
    const last = document.createElement("div");
    last.className = "chat-last";
    last.textContent = c.last || "ابدأ المحادثة";
    info.append(top, last);
    li.append(av, info);
    li.onclick = () => openChat(c.public_id, c.username, c.avatar);
    ul.appendChild(li);
  });
}

function renderHistory(msgs) {
  const box = $("messages");
  box.innerHTML = "";
  msgs.forEach((m) => addMsg(m.text, m.mine, m.from, m.kind, m.avatar, "", m.status, m.id));
}

function addMsg(text, mine, from, kind = "text", avatar = "", cid = "", status = "", id = 0) {
  const div = document.createElement("div");
  div.className = "msg " + (mine ? "mine" : "theirs");
  if (cid) div.dataset.cid = cid;
  if (id) div.dataset.serverId = id;

  if (mine) {
    const tick = document.createElement("span");
    tick.className = "ticks";
    tick.textContent = status === "delivered" || status === "seen" ? "✓✓" : "✓";
    if (status === "seen") tick.classList.add("seen");
    else if (status === "delivered") tick.classList.add("delivered");
    div.appendChild(tick);
  }

  if (kind === "image") {
    const img = document.createElement("img");
    img.className = "chat-image";
    img.src = text;
    img.alt = "صورة";
    img.onclick = () => window.open(text, "_blank");
    div.appendChild(img);
  } else {
    const label = document.createElement("div");
    label.className = "msg-label";
    label.textContent = mine ? "أنت" : from || "";
    const body = document.createElement("div");
    body.className = "msg-body";
    body.innerHTML = highlightMentions(escapeHtml(text));
    body.querySelectorAll(".mention").forEach((span) => {
      span.title = "اضغط لفتح شات مع الشخص المذكور";
      span.onclick = () => {
        const mentionId = span.textContent.slice(1);
        if (mentionId === myId) {
          toast("ده إنت 😄");
          return;
        }
        pendingOpenId = mentionId;
        send({ type: "find", query: mentionId });
      };
    });
    div.append(label, body);
  }

  const box = $("messages");
  box.appendChild(div);
  box.scrollTop = box.scrollHeight;
  return div;
}

function addSystem(text) {
  const div = document.createElement("div");
  div.className = "system-msg";
  div.textContent = text;
  $("messages").appendChild(div);
}

function escapeHtml(s) {
  return s.replace(/[&<>"']/g, (c) => ({
    "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;",
  }[c]));
}

function highlightMentions(s) {
  return s.replace(/@[A-Za-z0-9-]{3,20}/g, (m) => `<span class="mention">${m}</span>`);
}

function openChat(id, name, avatar = "") {
  activeWith = id;
  activeName = name;
  activeAvatar = avatar || "";
  $("convName").textContent = name;
  $("convId").textContent = id;
  $("convProfileBtn").textContent = name.slice(0, 1).toUpperCase();
  setConvAvatar();
  $("app").classList.add("chat-open");
  send({ type: "open", with: id });
  send({ type: "read", with: id });
  renderChats();
}

function setConvAvatar() {
  const el = $("convAvatar");
  if (activeAvatar) {
    el.src = activeAvatar;
    el.classList.remove("hidden");
  } else {
    el.classList.add("hidden");
  }
}

function highlightChat(id) {
  const el = document.querySelector(`.chat-item[data-id="${CSS.escape(id)}"]`);
  if (el) {
    el.classList.add("flash");
    setTimeout(() => el.classList.remove("flash"), 1800);
  }
}

/* ------------------- الإرسال ------------------- */
function nextCid() {
  return "c" + ++msgCounter + "_" + Date.now();
}

$("sendForm").onsubmit = (e) => {
  e.preventDefault();
  const text = $("text").value.trim();
  if (!text) return;
  if (!activeWith) {
    toast("اختار محادثة أولاً");
    return;
  }
  const cid = nextCid();
  send({ type: "send", to: activeWith, text, client_id: cid });
  addMsg(text, true, me, "text", myAvatar, cid, "sent");
  $("text").value = "";
};

$("imageBtn").onclick = () => $("imageInput").click();
$("imageInput").onchange = (e) => {
  const file = e.target.files[0];
  if (!file) return;
  if (file.size > 3 * 1024 * 1024) {
    toast("الصورة كبيرة جداً (الحد 3MB)");
    e.target.value = "";
    return;
  }
  const reader = new FileReader();
  reader.onload = () => {
    if (!activeWith) {
      toast("اختار محادثة أولاً");
      return;
    }
    const cid = nextCid();
    send({ type: "image", to: activeWith, data: reader.result, client_id: cid });
    addMsg(reader.result, true, me, "image", myAvatar, cid, "sent");
  };
  reader.readAsDataURL(file);
  e.target.value = "";
};

$("mentionBtn").onclick = () => {
  const el = $("text");
  el.value += " @";
  el.focus();
};

$("findInput").addEventListener("keydown", (e) => {
  if (e.key === "Enter") {
    const q = $("findInput").value.trim();
    if (q) send({ type: "find", query: q });
  }
});

$("newChatBtn").onclick = () => {
  $("app").classList.remove("chat-open");
  $("findInput").focus();
};

$("backBtn").onclick = () => {
  activeWith = "";
  $("app").classList.remove("chat-open");
  $("convName").textContent = "اختر محادثة";
  $("convId").textContent = "";
  $("convAvatar").classList.add("hidden");
  $("messages").innerHTML = "";
  renderChats();
};

/* ------------------- البروفايل ------------------- */
function showProfile(name, id, canOpen, avatar = "") {
  profileTarget = { name, id, avatar: avatar || "" };
  $("pName").textContent = name;
  $("pId").textContent = id;
  $("openFromProfile").classList.toggle("hidden", !canOpen);
  $("newIdInput").value = id;

  const isMe = id === myId;
  $("avatarControls").classList.toggle("hidden", !isMe);
  $("idControls").classList.toggle("hidden", !isMe);
  $("removeAvatar").classList.toggle("hidden", !avatar);
  if (avatar) {
    $("pAvatar").src = avatar;
    $("pAvatar").classList.remove("hidden");
  } else {
    $("pAvatar").classList.add("hidden");
  }
  $("profileModal").classList.remove("hidden");
}

function updateMyAvatar() {
  const el = $("myAvatar");
  if (myAvatar) {
    el.src = myAvatar;
    el.classList.remove("hidden");
  } else {
    el.classList.add("hidden");
  }
}

$("myIdChip").onclick = () => showProfile(me, myId, false, myAvatar);
$("copyMyId").onclick = async () => toast((await copyText(myId)) ? "اتنسخ ✅" : "ما قدرش ينسخ");
$("convProfileBtn").onclick = () => {
  if (activeWith) showProfile(activeName, activeWith, false, activeAvatar);
};
$("closeModal").onclick = () => $("profileModal").classList.add("hidden");
$("copyIdBtn").onclick = async () =>
  toast((await copyText($("pId").textContent)) ? "اتنسخ ✅" : "ما قدرش ينسخ");

async function copyText(text) {
  try {
    if (navigator.clipboard && window.isSecureContext) {
      await navigator.clipboard.writeText(text);
      return true;
    }
  } catch (e) {
    /* نجرب الطريقة القديمة تحت */
  }
  const ta = document.createElement("textarea");
  ta.value = text;
  ta.setAttribute("readonly", "");
  ta.style.position = "fixed";
  ta.style.top = "-1000px";
  document.body.appendChild(ta);
  ta.select();
  ta.setSelectionRange(0, ta.value.length);
  let ok = false;
  try {
    ok = document.execCommand("copy");
  } catch (e) {
    ok = false;
  }
  ta.remove();
  return ok;
}

$("avatarInput").onchange = (e) => {
  const file = e.target.files[0];
  if (!file) return;
  if (file.size > 3 * 1024 * 1024) {
    toast("الصورة كبيرة جداً (الحد 3MB)");
    e.target.value = "";
    return;
  }
  const reader = new FileReader();
  reader.onload = async () => {
    const res = await fetch("/api/avatar", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ token, avatar: reader.result }),
    });
    const data = await res.json();
    if (!res.ok) {
      toast(data.error || "خطأ");
      return;
    }
    myAvatar = reader.result;
    updateMyAvatar();
    $("pAvatar").src = myAvatar;
    $("pAvatar").classList.remove("hidden");
    $("removeAvatar").classList.remove("hidden");
    toast("اتحدثت الصورة ✅");
  };
  reader.readAsDataURL(file);
  e.target.value = "";
};

$("removeAvatar").onclick = async () => {
  const res = await fetch("/api/avatar", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ token, avatar: "" }),
  });
  if (res.ok) {
    myAvatar = "";
    updateMyAvatar();
    $("pAvatar").classList.add("hidden");
    $("removeAvatar").classList.add("hidden");
    toast("اتمسحت الصورة");
  }
};

$("saveIdBtn").onclick = async () => {
  const newId = $("newIdInput").value.trim().toUpperCase();
  const res = await fetch("/api/change_id", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ token, new_id: newId }),
  });
  const data = await res.json();
  if (!res.ok) {
    toast(data.error || "خطأ");
    return;
  }
  myId = data.public_id;
  localStorage.setItem("chat_id", myId);
  $("pId").textContent = myId;
  $("myIdChip").textContent = myId;
  $("newIdInput").value = myId;
  toast("اتغير الايدي ✅");
};

$("openFromProfile").onclick = () => {
  $("profileModal").classList.add("hidden");
  openChat(profileTarget.id, profileTarget.name, profileTarget.avatar);
};

/* ------------------- خروج وتنبيهات ------------------- */
$("logoutBtn").onclick = () => {
  localStorage.clear();
  if (ws) ws.close();
  location.reload();
};

function toast(text) {
  const d = document.createElement("div");
  d.className = "toast";
  d.textContent = text;
  $("toastArea").appendChild(d);
  setTimeout(() => d.remove(), 3500);
}
