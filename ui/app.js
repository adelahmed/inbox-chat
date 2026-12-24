(() => {
  const $ = (id) => document.getElementById(id);
  const invoke = (cmd, args) => window.__TAURI__.core.invoke(cmd, args);
  const esc = (s) => String(s ?? "").replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" }[c]));
  const errText = (e) => (typeof e === "string" ? e : (e && e.message) || String(e));
  const store = {
    get(k, d) { try { const v = localStorage.getItem(k); return v === null ? d : JSON.parse(v); } catch (_) { return d; } },
    set(k, v) { try { localStorage.setItem(k, JSON.stringify(v)); } catch (_) { /* storage unavailable */ } },
  };

  // ------------------------------------------------------------------ helpers
  function fmtWhen(iso, long) {
    if (!iso) return "";
    const d = new Date(iso);
    if (isNaN(d)) return "";
    const now = new Date();
    const time = d.toLocaleTimeString("en-GB", { hour: "2-digit", minute: "2-digit" });
    if (long) return d.toLocaleDateString("en-GB", { weekday: "short", day: "numeric", month: "short", year: "numeric" }) + " " + time;
    if (d.toDateString() === now.toDateString()) return time;
    const days = (now - d) / 864e5;
    if (days < 6) return d.toLocaleDateString("en-GB", { weekday: "short" }) + " " + time;
    if (d.getFullYear() === now.getFullYear()) return d.toLocaleDateString("en-GB", { day: "numeric", month: "short" });
    return d.toLocaleDateString("en-GB");
  }
  const fmtSize = (n) => (n >= 1048576 ? (n / 1048576).toFixed(1) + " MB" : n >= 1024 ? Math.round(n / 1024) + " KB" : n + " B");
  const initials = (name) => (String(name || "?").trim().split(/\s+/).slice(0, 2).map((w) => w[0]).join("") || "?").toUpperCase();
  const extOf = (name) => (String(name).match(/\.([a-z0-9]+)$/i) || ["", ""])[1].toLowerCase();
  const PREVIEWABLE = new Set(["png", "jpg", "jpeg", "gif", "bmp", "webp", "pdf", "txt", "csv", "log", "md", "json", "xml", "ics", "vcf", "tsv"]);
  function extClass(ext) {
    if (ext === "pdf") return "pdf";
    if (/^docx?$|^rtf$|^odt$/.test(ext)) return "doc";
    if (/^xlsx?$|^xlsm$|^csv$|^ods$/.test(ext)) return "xls";
    if (/^pptx?$|^odp$/.test(ext)) return "ppt";
    if (/^(png|jpe?g|gif|bmp|webp|svg|tiff?)$/.test(ext)) return "img";
    if (/^(zip|rar|7z|gz)$/.test(ext)) return "zip";
    return "";
  }

  let toastTimer = null;
  function toast(text, bad) {
    let t = $("toast");
    if (!t) {
      t = document.createElement("div"); t.id = "toast";
      t.style.cssText = "position:fixed;left:50%;bottom:24px;transform:translateX(-50%);max-width:70vw;padding:9px 16px;border-radius:8px;font-size:13px;z-index:50;box-shadow:0 8px 24px rgba(0,0,0,.18)";
      document.body.appendChild(t);
    }
    t.textContent = text;
    t.style.background = bad ? "#b91c1c" : "#1d2433"; t.style.color = "#fff"; t.hidden = false;
    clearTimeout(toastTimer); toastTimer = setTimeout(() => { t.hidden = true; }, bad ? 7000 : 3500);
  }

  // ------------------------------------------------------------------ resizable panes
  for (const v of ["--w-folders", "--w-list", "--w-chat"]) {
    const w = store.get("pane" + v, null);
    if (w) document.documentElement.style.setProperty(v, w + "px");
  }
  document.querySelectorAll(".splitter").forEach((sp) => {
    sp.addEventListener("pointerdown", (e) => {
      const v = sp.dataset.var, min = +sp.dataset.min, max = +sp.dataset.max, invert = !!sp.dataset.invert;
      const start = parseInt(getComputedStyle(document.documentElement).getPropertyValue(v)) || 300, x0 = e.clientX;
      sp.setPointerCapture(e.pointerId); sp.classList.add("drag");
      const move = (ev) => {
        const w = Math.max(min, Math.min(max, start + (invert ? x0 - ev.clientX : ev.clientX - x0)));
        document.documentElement.style.setProperty(v, w + "px");
      };
      const up = () => {
        sp.removeEventListener("pointermove", move); sp.classList.remove("drag");
        store.set("pane" + v, parseInt(getComputedStyle(document.documentElement).getPropertyValue(v)));
        fitBody();
      };
      sp.addEventListener("pointermove", move);
      sp.addEventListener("pointerup", up, { once: true });
    });
  });

  // ------------------------------------------------------------------ folders
  const SPECIAL_ORDER = ["inbox", "drafts", "sent", "deleted", "junk", "outbox"];
  const SPECIAL_ICON = { inbox: "📥", drafts: "📝", sent: "📤", deleted: "🗑", junk: "⚠", outbox: "📮" };
  const expanded = new Set(store.get("expanded", []));
  let currentFolder = null;   // {path, name, special}
  let mailSource = "Outlook"; // health().source: "Outlook", "Exchange" or "Sample mailbox"
  const onExchange = () => mailSource === "Exchange";

  function sortNodes(nodes) {
    const rank = (n) => (n.special ? SPECIAL_ORDER.indexOf(n.special) : 99);
    return [...nodes].sort((a, b) => rank(a) - rank(b) || a.name.localeCompare(b.name));
  }

  function renderTree(nodes, parent) {
    const ul = document.createElement("ul");
    for (const n of sortNodes(nodes)) {
      const li = document.createElement("li");
      const row = document.createElement("div");
      const open = expanded.has(n.path);
      row.className = "node" + (n.unread ? " has-unread" : "") + (currentFolder && currentFolder.path === n.path ? " active" : "");
      row.dataset.path = n.path;
      row.title = n.path;
      row.innerHTML = `<span class="tw">${n.children.length ? (open ? "▾" : "▸") : ""}</span>` +
        `<span class="ic">${SPECIAL_ICON[n.special] || "📁"}</span><span class="nm" dir="auto"></span>` +
        `<span class="ct">${n.special === "drafts" ? (n.total || "") : (n.unread || "")}</span>`;
      row.querySelector(".nm").textContent = n.name;
      row.addEventListener("click", (e) => {
        if (e.target.closest(".tw") && n.children.length) {
          open ? expanded.delete(n.path) : expanded.add(n.path);
          store.set("expanded", [...expanded]);
          renderFolders();
          return;
        }
        selectFolder(n);
      });
      li.appendChild(row);
      if (n.children.length && open) li.appendChild(renderTree(n.children, li));
      ul.appendChild(li);
    }
    return ul;
  }

  let folderData = [];
  function renderFolders() { $("folder-tree").replaceChildren(renderTree(folderData)); }

  async function loadFolders(selectDefault) {
    if (!folderData.length) $("folder-tree").innerHTML = `<div class="loading">Connecting to ${onExchange() ? "Exchange" : "Outlook"}…</div>`;
    try {
      folderData = await invoke("folders");
      renderFolders();
      if (selectDefault) {
        const inbox = folderData.find((n) => n.special === "inbox");
        selectFolder(inbox || { path: "inbox", name: "Inbox", special: "inbox" });
      }
    } catch (e) {
      $("folder-tree").innerHTML = `<div class="pane-error">${esc(errText(e))}<br><button class="ghost" type="button">Try again</button>
        <button class="ghost" type="button" title="Classic Outlook or your Exchange server">Mailbox…</button></div>`;
      const [again, mailbox] = $("folder-tree").querySelectorAll("button");
      again.addEventListener("click", () => loadFolders(selectDefault));
      mailbox.addEventListener("click", () => openMailbox());
    }
  }
  $("refresh-folders").addEventListener("click", () => loadFolders(false));

  // ------------------------------------------------------------------ message list
  let listOffset = 0, listToken = 0, selectedId = null;

  function selectFolder(n) {
    currentFolder = n;
    $("list-title").textContent = n.name;
    document.querySelectorAll(".node").forEach((el) => el.classList.toggle("active", el.dataset.path === n.path));
    loadList(false);
  }

  const TAG_LABEL = { to_you: "To you", cc_you: "CC", mentions_you: "Mentions you", department: "Department", request: "Request" };
  const isForYou = (tags) => (tags || []).some((t) => t === "to_you" || t === "mentions_you" || t === "department");
  const tagsHtml = (tags) => (tags || []).map((t) => `<span class="tag ${esc(t)}">${esc(TAG_LABEL[t] || t)}</span>`).join("");
  function applyForMe() {
    const on = $("for-me").checked;
    document.querySelectorAll(".mi").forEach((el) => { el.hidden = on && !el.classList.contains("for-you"); });
  }
  $("for-me").addEventListener("change", () => { store.set("forMe", $("for-me").checked); applyForMe(); });
  $("for-me").checked = store.get("forMe", false);

  function renderItem(s) {
    const el = document.createElement("div");
    el.className = "mi" + (s.unread ? " unread" : "") + (s.id === selectedId ? " active" : "") + (isForYou(s.tags) ? " for-you" : "");
    el.dataset.id = s.id;
    el.setAttribute("role", "option");
    el.innerHTML = `<div class="r1"><span class="from" dir="auto"></span><span class="when"></span></div>` +
      `<div class="subj" dir="auto"></div><div class="prev" dir="auto"></div>`;
    el.querySelector(".from").textContent = s.from_name || s.from || "(unknown sender)";
    el.querySelector(".when").textContent = fmtWhen(s.received);
    const subj = el.querySelector(".subj");
    if (s.importance === "high") subj.insertAdjacentHTML("afterbegin", '<span class="imp">! </span>');
    subj.appendChild(document.createTextNode(s.subject));
    if (s.attachments) subj.insertAdjacentHTML("beforeend", `<span class="flags">📎${s.attachments > 1 ? s.attachments : ""}</span>`);
    el.querySelector(".prev").textContent = s.preview || "";
    if (s.tags && s.tags.length) el.insertAdjacentHTML("beforeend", `<div class="r3 tags">${tagsHtml(s.tags)}</div>`);
    el.addEventListener("click", () => openEmail(s.id));
    return el;
  }

  async function loadList(append) {
    const box = $("message-list"), token = ++listToken;
    if (!append) { listOffset = 0; box.innerHTML = '<div class="loading">Loading…</div>'; }
    box.querySelector(".more")?.remove();
    try {
      const page = await invoke("messages", { folder: currentFolder.path, offset: listOffset });
      if (token !== listToken) return;
      if (!append) box.replaceChildren();
      page.items.forEach((s) => box.appendChild(renderItem(s)));
      applyForMe();
      listOffset += page.items.length;
      if (!box.children.length) box.innerHTML = '<div class="list-empty">No emails in this folder.</div>';
      if (page.has_more) {
        const b = document.createElement("button");
        b.className = "ghost more"; b.type = "button"; b.textContent = "Load more";
        b.addEventListener("click", () => loadList(true));
        box.appendChild(b);
      }
    } catch (e) {
      if (token !== listToken) return;
      box.innerHTML = `<div class="pane-error">${esc(errText(e))}</div>`;
    }
  }
  $("refresh-list").addEventListener("click", () => currentFolder && loadList(false));
  $("message-list").addEventListener("keydown", (e) => {
    if (e.key !== "ArrowDown" && e.key !== "ArrowUp") return;
    const items = [...document.querySelectorAll(".mi")];
    const i = items.findIndex((el) => el.dataset.id === selectedId);
    const next = items[e.key === "ArrowDown" ? Math.min(items.length - 1, i + 1) : Math.max(0, i - 1)];
    if (next) { e.preventDefault(); openEmail(next.dataset.id); next.scrollIntoView({ block: "nearest" }); }
  });

  // ------------------------------------------------------------------ reading pane
  let readToken = 0, current = null;

  function bodyDoc(m) {
    let html = m.html || "";
    let blocked = 0;
    if (html.trim()) {
      html = html.replace(/<script\b[\s\S]*?<\/script\s*>/gi, "")
                 .replace(/(<img\b[^>]*?\ssrc\s*=\s*["']?)cid:[^"'\s>]*/gi, "$1data:,");
      blocked = (html.match(/<img\b[^>]*?\ssrc\s*=\s*["']?https?:/gi) || []).length;
    } else {
      html = `<pre dir="auto" style="white-space:pre-wrap;font:inherit;margin:0">${esc(m.text)}</pre>`;
    }
    // A strict policy inside the frame too: no scripts, no remote content (like Outlook's
    // "download pictures" off), inline styles allowed for email formatting.
    // Tables keep the widths the sender gave them (as in Outlook) and scroll sideways when wider than
    // the pane; "overflow-wrap:anywhere" or a max-width would squeeze their columns to a letter or two.
    const head = `<meta http-equiv="Content-Security-Policy" content="default-src 'none'; img-src data:; style-src 'unsafe-inline'; font-src data:">` +
      `<base target="_blank"><style>html,body{margin:0;padding:0;font:14px/1.5 "Segoe UI",Calibri,Tahoma,Arial,sans-serif;color:#1d2433}` +
      `html{overflow-x:auto}body{padding:4px 2px;overflow-wrap:break-word}img{max-width:100%;height:auto}</style>`;
    return { doc: `<!DOCTYPE html><html><head>${head}</head><body dir="auto">${html}</body></html>`, blocked };
  }

  function fitBody() {
    const f = document.querySelector(".rd-body iframe");
    try {
      const d = f && f.contentDocument;
      const el = d && d.documentElement;
      // Room for the sideways scrollbar when a wide table overflows the pane.
      if (el) f.style.height = Math.max(60, el.scrollHeight + (el.scrollWidth > el.clientWidth ? 22 : 4)) + "px";
    } catch (_) { /* not ready */ }
  }
  window.addEventListener("resize", fitBody);

  function attachmentChip(m, a) {
    const ext = extOf(a.name), can = PREVIEWABLE.has(ext);
    const el = document.createElement("div");
    el.className = "att";
    el.innerHTML = `<span class="ext ${extClass(ext)}">${esc(ext || "file")}</span>` +
      `<div class="an"><div class="n" dir="auto"></div><div class="s">${esc(fmtSize(a.size))}</div></div><div class="acts"></div>`;
    el.querySelector(".n").textContent = a.name; el.title = a.name;
    const acts = el.querySelector(".acts");
    if (can) {
      const p = document.createElement("button"); p.type = "button"; p.textContent = "Preview";
      p.addEventListener("click", () => previewAttachment(m.id, a)); acts.appendChild(p);
    }
    const o = document.createElement("button"); o.type = "button"; o.textContent = "Open";
    o.title = "Open in its app (e.g. PowerPoint). Opens in Protected View, like Outlook.";
    o.addEventListener("click", () => openAttachment(m.id, a)); acts.appendChild(o);
    return el;
  }

  function renderReader(m) {
    const r = $("reader");
    r.replaceChildren();
    const tools = document.createElement("div");
    tools.className = "rd-tools";
    const btn = (label, cls, fn, title) => {
      const b = document.createElement("button"); b.type = "button"; b.className = "ghost " + (cls || ""); b.textContent = label;
      if (title) b.title = title;
      b.addEventListener("click", fn); tools.appendChild(b);
    };
    if (!m.is_draft) {
      btn("✨ Draft reply", "ai", () => prefill(`Draft a reply to [${m.id}]: `), "The assistant reads the thread and saves a reply in Drafts");
      btn("✨ Draft reply all", "ai", () => prefill(`Draft a reply-all to [${m.id}]: `));
      btn("✨ Forward", "ai", () => prefill(`Forward [${m.id}] to `), "Saves a forward (with attachments) in Drafts");
      btn("✨ Summarize thread", "ai", () => ask(`Summarize the thread of [${m.id}] and list what needs my action.`));
    }
    const app = onExchange() ? "Outlook on the web" : "Outlook";
    btn(m.is_draft ? `Open in ${app} to edit / send` : `Open in ${app}`, "", async () => {
      try { await invoke("open_in_outlook", { id: m.id }); } catch (e) { toast(errText(e), true); }
    }, onExchange() ? "Opens this item in Outlook on the web, in your browser" : "Opens this item in Outlook's own window");
    r.appendChild(tools);

    const ins = document.createElement("div");
    ins.className = "insights"; ins.id = "insights";
    r.appendChild(ins);

    const head = document.createElement("div");
    head.className = "rd-head";
    head.innerHTML = `<h2 class="rd-subject" dir="auto"></h2>
      <div class="rd-from"><div class="avatar"></div>
        <div class="rd-meta"><div><span class="nm" dir="auto"></span> <span class="addr"></span></div>
          <div class="line to" dir="auto"></div><div class="line cc" dir="auto"></div></div>
        <div class="rd-date"></div></div>`;
    const subj = head.querySelector(".rd-subject");
    if (m.is_draft) subj.insertAdjacentHTML("afterbegin", '<span class="rd-draft">DRAFT</span>');
    subj.appendChild(document.createTextNode(m.subject));
    head.querySelector(".avatar").textContent = initials(m.from_name || m.from);
    head.querySelector(".nm").textContent = m.from_name || m.from;
    head.querySelector(".addr").textContent = m.from && m.from !== m.from_name ? `<${m.from}>` : "";
    head.querySelector(".to").textContent = m.to ? "To: " + m.to : "";
    head.querySelector(".cc").textContent = m.cc ? "Cc: " + m.cc : "";
    head.querySelector(".rd-date").textContent = fmtWhen(m.received, true);
    if (m.last_action) {
      // Outlook's "You replied/forwarded on …" status.
      const icon = m.last_action === "forwarded" ? "→" : "↩";
      head.insertAdjacentHTML("beforeend", `<div class="rd-status">${icon} You ${esc(m.last_action)}${m.last_action_at ? " · " + esc(fmtWhen(m.last_action_at, true)) : ""}</div>`);
    }
    r.appendChild(head);

    if (m.attachments.length) {
      const atts = document.createElement("div");
      atts.className = "atts";
      m.attachments.forEach((a) => atts.appendChild(attachmentChip(m, a)));
      r.appendChild(atts);
    }

    const { doc, blocked } = bodyDoc(m);
    if (blocked) {
      const note = document.createElement("div");
      note.className = "blocked-note";
      note.textContent = `${blocked} external picture${blocked > 1 ? "s" : ""} not downloaded, to protect your privacy. Open in ${onExchange() ? "Outlook on the web" : "Outlook"} to see them.`;
      r.appendChild(note);
    }
    const body = document.createElement("div");
    body.className = "rd-body";
    const frame = document.createElement("iframe");
    frame.setAttribute("sandbox", "allow-same-origin"); // no scripts, forms or navigation
    frame.setAttribute("title", "Email body");
    frame.srcdoc = doc;
    frame.addEventListener("load", () => {
      fitBody();
      setTimeout(fitBody, 300);
      try {
        frame.contentDocument.addEventListener("click", (e) => {
          const a = e.target.closest && e.target.closest("a[href]");
          if (!a) return;
          e.preventDefault();
          const href = a.getAttribute("href") || "";
          if (/^https?:\/\//i.test(href)) {
            if (confirm(`Open this link in your browser?\n\n${href}`)) invoke("open_url", { url: href }).catch((er) => toast(errText(er), true));
          } else if (/^mailto:/i.test(href)) {
            prefill(`Draft a new email to ${href.replace(/^mailto:/i, "").split("?")[0]}: `);
          }
        });
      } catch (_) { /* ignore */ }
    });
    body.appendChild(frame);
    r.appendChild(body);

    const hist = document.createElement("div");
    hist.className = "history"; hist.id = "history";
    hist.innerHTML = '<h3>Conversation history</h3><div class="loading">Loading…</div>';
    r.appendChild(hist);
    r.scrollTop = 0;
  }

  function renderHistory(msgs, currentId) {
    const h = $("history");
    if (!h) return;
    if (msgs.length <= 1) { h.remove(); return; }
    h.innerHTML = `<h3>Conversation history · ${msgs.length} messages</h3>`;
    for (const t of [...msgs].reverse()) {
      const el = document.createElement("div");
      el.className = "hm" + (t.id === currentId ? " current" : "");
      el.innerHTML = `<div class="hm-head"><span class="nm" dir="auto"></span><span class="dt"></span></div><div class="hm-body" dir="auto"></div>`;
      el.querySelector(".nm").textContent = (t.from_name || t.from) + (t.id === currentId ? "  (this email)" : "");
      el.querySelector(".dt").textContent = fmtWhen(t.received, true);
      el.querySelector(".hm-body").textContent = t.body || "(no text)";
      el.querySelector(".hm-head").title = "Open this message";
      el.querySelector(".hm-head").addEventListener("click", () => { if (t.id !== currentId) openEmail(t.id); });
      if ((t.body || "").split("\n").length > 5 || (t.body || "").length > 400) {
        const more = document.createElement("button");
        more.className = "hm-more"; more.type = "button"; more.textContent = "Show more";
        more.addEventListener("click", () => { el.classList.toggle("open"); more.textContent = el.classList.contains("open") ? "Show less" : "Show more"; });
        el.appendChild(more);
      }
      h.appendChild(el);
    }
  }

  // ------------------------------------------------------------------ ✨ insights panel
  let insToken = 0, insTimer = null, profileCache = null;

  function relRow(m) {
    if (!(m.tags || []).length) return "";
    const matched = (m.matched || []).length ? ` <span dir="auto">· ${esc(m.matched.join("، "))}</span>` : "";
    return `<div class="rel">${tagsHtml(m.tags)}${matched}</div>`;
  }

  function insIdle(box, m) {
    box.innerHTML = `<div class="ins-head">✨ Assistant<span class="meta"></span><button type="button">Summarize &amp; suggest reply</button></div>` +
      (relRow(m) ? `<div class="ins-body">${relRow(m)}</div>` : "");
    box.querySelector("button").addEventListener("click", () => startInsights(m, false, true));
  }

  function startInsights(m, force, now) {
    const box = $("insights");
    if (!box) return;
    const auto = !profileCache || profileCache.profile.learning.auto_suggest;
    if (!auto && !now && !force) { insIdle(box, m); return; }
    box.innerHTML = `<div class="ins-head">✨ Assistant<span class="meta"></span></div><div class="ins-loading">Reading the thread…</div>`;
    const token = ++insToken;
    clearTimeout(insTimer);
    insTimer = setTimeout(async () => {
      try {
        const i = await invoke("insights", { id: m.id, force: !!force });
        if (token === insToken && $("insights")) renderInsights($("insights"), m, i);
      } catch (e) {
        if (token !== insToken || !$("insights")) return;
        const b = $("insights");
        b.innerHTML = `<div class="ins-head">✨ Assistant<span class="meta"></span><button type="button">Try again</button></div>` +
          `<div class="ins-error" dir="auto">${esc(errText(e))}</div>`;
        b.querySelector("button").addEventListener("click", () => startInsights(m, true));
      }
    }, force || now ? 0 : 500);
  }

  function renderInsights(box, m, i) {
    const st = (profileCache && profileCache.profile.style) || {};
    const meta = [i.provider && llmInfo ? llmInfo.label : i.provider, i.model, i.cached ? "saved" : ""].filter(Boolean).join(" · ");
    let html = `<div class="ins-head">✨ Assistant<span class="meta">${esc(meta)}</span>` +
      `<button type="button" data-a="regen" title="Ask again">Regenerate</button><button type="button" data-a="toggle">Hide</button></div>` +
      `<div class="ins-body">${relRow(m)}`;
    html += `<h4>Summary</h4><p dir="auto">${esc(i.summary || "—")}</p>`;
    html += `<h4>What you need to do</h4>` + (i.actions.length
      ? `<ul dir="auto">${i.actions.map((a) => `<li>${esc(a)}</li>`).join("")}</ul>` : `<p class="muted" dir="auto">Nothing for you to do.</p>`);
    if (i.needs_reply && i.reply) {
      const basis = i.examples_used ? `based on your past replies` : `in your style`;
      const font = st.enabled ? `font-family:'${String(st.font_family || "").replace(/['";<>]/g, "")}',Arial;` : "";
      html += `<h4>Suggested reply <span style="text-transform:none;letter-spacing:0">· ${basis}</span></h4>
        <div class="reply-box">
          ${st.enabled ? `<div class="gl" dir="rtl">${esc((st.greeting_single || "").split("{name}")[0])}<input type="text" class="gname" dir="auto" title="How to address the recipient"></div>
            <div class="gl" style="font-size:11px">Greeting and sign-off are finalised from the actual recipients when saved («للجميع» for several).</div>` : ""}
          <textarea class="rbody" dir="${st.enabled && st.rtl ? "rtl" : "auto"}" style="${font}"></textarea>
          ${st.enabled ? `<div class="sl" dir="rtl" style="white-space:pre-line">${esc(st.signoff || "")}</div>` : ""}
          <div class="reply-actions">
            <button type="button" class="primary" data-a="save">Save to Drafts</button>
            <button type="button" class="ghost" data-a="saveall">Save as Reply all</button>
            <button type="button" class="ghost" data-a="chat">Refine in chat</button>
          </div>
        </div>`;
    }
    html += `</div>`;
    box.innerHTML = html;
    const ta = box.querySelector(".rbody");
    if (ta) { ta.value = i.reply; ta.style.height = Math.min(320, Math.max(90, ta.scrollHeight + 4)) + "px"; }
    const gn = box.querySelector(".gname");
    if (gn) gn.value = i.greeting_name || "";
    box.querySelectorAll("[data-a]").forEach((b) => b.addEventListener("click", async () => {
      const a = b.dataset.a;
      if (a === "regen") return startInsights(m, true);
      if (a === "toggle") { const body = box.querySelector(".ins-body"); body.hidden = !body.hidden; b.textContent = body.hidden ? "Show" : "Hide"; return; }
      if (a === "chat") return prefill(`Draft a reply to [${m.id}]. Start from this text and improve it:\n${ta.value}\n\nChanges: `);
      b.disabled = true;
      try {
        const res = await invoke("save_reply", { id: m.id, body: ta.value, greetingName: gn ? gn.value : null, replyAll: a === "saveall" });
        toast(`Saved in Drafts as ${res.id} — nothing was sent.`);
        markReadInUi(m.id);
        if (currentFolder && currentFolder.special === "drafts") loadList(false);
      } catch (e) { toast(errText(e), true); } finally { b.disabled = false; }
    }));
  }

  /// The email is now read in Outlook: un-bold it in the list and refresh the folder counts.
  function markReadInUi(id) {
    document.querySelectorAll(`.mi[data-id="${CSS.escape(id)}"]`).forEach((el) => el.classList.remove("unread"));
    loadFolders(false);
  }

  async function openEmail(id) {
    selectedId = id;
    document.querySelectorAll(".mi").forEach((el) => el.classList.toggle("active", el.dataset.id === id));
    const token = ++readToken;
    $("reader").innerHTML = '<div class="placeholder">Opening…</div>';
    try {
      const m = await invoke("open_message", { id });
      if (token !== readToken) return;
      current = m;
      renderReader(m);
      setContext(m);
      startInsights(m);
      if (m.marked_read) markReadInUi(id);
      const thread = await invoke("message_thread", { id }).catch(() => []);
      if (token === readToken) renderHistory(thread, id);
    } catch (e) {
      if (token === readToken) $("reader").innerHTML = `<div class="pane-error">${esc(errText(e))}</div>`;
    }
  }

  // ------------------------------------------------------------------ attachments
  const viewer = $("viewer");
  let viewerUrl = null, viewerAtt = null;
  function closeViewer() {
    viewer.close();
    if (viewerUrl) { URL.revokeObjectURL(viewerUrl); viewerUrl = null; }
    $("viewer-body").replaceChildren();
  }
  $("viewer-close").addEventListener("click", closeViewer);
  viewer.addEventListener("cancel", (e) => { e.preventDefault(); closeViewer(); });
  $("viewer-open").addEventListener("click", () => viewerAtt && openAttachment(viewerAtt.id, viewerAtt.a));

  async function openAttachment(id, a) {
    toast(`Opening ${a.name}…`);
    try { await invoke("attachment_open", { id, index: a.index }); } catch (e) { toast(errText(e), true); }
  }

  async function previewAttachment(id, a) {
    viewerAtt = { id, a };
    $("viewer-title").textContent = a.name;
    const body = $("viewer-body");
    body.innerHTML = '<div class="msg-box">Loading preview…</div>';
    viewer.showModal();
    try {
      const p = await invoke("attachment_preview", { id, index: a.index });
      if (!p.previewable) { body.innerHTML = `<div class="msg-box">${esc(p.reason || "No preview for this file type.")}<br>Use “Open in app”.</div>`; return; }
      const bin = Uint8Array.from(atob(p.data), (c) => c.charCodeAt(0));
      if (p.mime.startsWith("image/")) {
        const img = document.createElement("img"); img.alt = a.name;
        img.src = `data:${p.mime};base64,${p.data}`;
        body.replaceChildren(img);
      } else if (p.mime === "application/pdf") {
        viewerUrl = URL.createObjectURL(new Blob([bin], { type: "application/pdf" }));
        const f = document.createElement("iframe"); f.title = a.name; f.src = viewerUrl;
        body.replaceChildren(f);
      } else {
        const pre = document.createElement("pre"); pre.dir = "auto";
        pre.textContent = new TextDecoder("utf-8").decode(bin);
        body.replaceChildren(pre);
      }
    } catch (e) {
      body.innerHTML = `<div class="msg-box error">${esc(errText(e))}</div>`;
    }
  }

  // ------------------------------------------------------------------ chat
  const thread = $("thread"), input = $("input"), send = $("send"), scroller = $("scroller");
  let conversationId = null, busy = false, llmInfo = null, mailOk = false, viewing = null, conversations = [];

  function setContext(m) {
    viewing = m ? { id: m.id, subject: m.subject } : null;
    $("context").hidden = !viewing;
    if (viewing) { $("context-ref").textContent = viewing.id; $("context-ref").dataset.ref = viewing.id; $("context-subject").textContent = viewing.subject; }
    input.placeholder = viewing ? `About ${viewing.id}: reply, forward to…, summarize… (or ask about anything)` : "Ask, or say what to draft…";
    if ($("empty")) showEmpty();
  }
  $("context-clear").addEventListener("click", () => setContext(null));

  function prefill(text) {
    input.value = text; autosize(); input.focus();
    input.setSelectionRange(text.length, text.length);
  }

  function md(text) {
    const lines = esc(text).split("\n");
    let html = "", list = null, para = [];
    const inline = (s) => s
      .replace(/`([^`]+)`/g, "<code>$1</code>")
      .replace(/\*\*([^*]+)\*\*/g, "<strong>$1</strong>")
      .replace(/\[?\b(m\d{1,6})\b\]?/g, '<span class="ref" data-ref="$1" title="Open this email">$1</span>');
    const flushPara = () => { if (para.length) { html += `<p dir="auto">${inline(para.join("<br>"))}</p>`; para = []; } };
    const flushList = () => { if (list) { html += `</${list}>`; list = null; } };
    for (const raw of lines) {
      const line = raw.trimEnd();
      let m;
      if (!line.trim()) { flushPara(); flushList(); continue; }
      if ((m = line.match(/^#{1,4}\s+(.*)/))) { flushPara(); flushList(); html += `<h3 dir="auto">${inline(m[1])}</h3>`; continue; }
      if ((m = line.match(/^\s*[-*•]\s+(.*)/)) || (m = line.match(/^\s*\d+[.)]\s+(.*)/))) {
        flushPara();
        const type = /^\s*\d/.test(line) ? "ol" : "ul";
        if (list !== type) { flushList(); html += `<${type} dir="auto">`; list = type; }
        html += `<li>${inline(m[1])}</li>`;
        continue;
      }
      flushList(); para.push(line);
    }
    flushPara(); flushList();
    return html;
  }
  const userHtml = (text, about) => (about ? `<div class="about-tag">about <span class="ref" data-ref="${esc(about)}">${esc(about)}</span></div>` : "") +
    `<p dir="auto">${esc(text).replace(/\[?\b(m\d{1,6})\b\]?/g, '<span class="ref" data-ref="$1">$1</span>').replace(/\n/g, "<br>")}</p>`;

  function showEmpty() {
    thread.replaceChildren($("empty-tpl").content.cloneNode(true));
    if (viewing) {
      // Suggestions for the open email.
      $("empty").querySelector("h2").textContent = "What should I do with this email?";
      $("empty").querySelector(".chips").innerHTML =
        ["Summarize this email", "What do I need to do?", "Draft a reply", "لخّص هذه الرسالة وما المطلوب مني"]
          .map((t) => `<button class="chip" type="button" dir="auto">${esc(t)}</button>`).join("") +
        `<button class="chip" type="button" data-prefill="Forward this email to ">Forward to…</button>`;
    }
    updatePrivacy();
  }

  function add(role, html, steps) {
    $("empty")?.remove();
    const row = document.createElement("div");
    row.className = `msg ${role}`;
    let inner = "";
    if (steps && steps.length) inner += '<div class="steps">' + steps.map((s) => `<span class="step${s.ok ? "" : " err"}">${esc(s.label)}</span>`).join("") + "</div>";
    row.innerHTML = `<div class="bubble" dir="auto">${inner}${html}</div>`;
    thread.appendChild(row);
    scroller.scrollTop = scroller.scrollHeight;
    return row;
  }

  /// `general`: a mailbox-wide question (e.g. the Follow-up button) — not about the open email.
  async function ask(text, general) {
    if (busy || !text.trim()) return;
    busy = true; send.disabled = true;
    const about = general ? null : viewing && viewing.id;
    add("user", userHtml(text, about));
    input.value = ""; autosize();
    const pending = add("assistant", '<span class="typing">Working through your mailbox…</span>');
    try {
      const data = await invoke("chat", { conversationId, message: text, viewing: about });
      pending.remove();
      const row = add("assistant", md(data.reply || ""), data.steps);
      if (data.followups) renderFollowups(row, data.followups);
      conversationId = data.conversation_id;
      await refreshConversations();
      const steps = data.steps || [];
      if (steps.some((s) => s.ok && /draft/.test(s.tool))) toast("Saved in Drafts — nothing was sent.");
      // Emails the assistant read or acted on are now marked read in Outlook: refresh counts and the list.
      if (steps.some((s) => s.ok && /draft|read_/.test(s.tool))) {
        loadFolders(false);
        if (currentFolder) loadList(false);
      }
    } catch (e) {
      pending.remove();
      add("assistant", `<p class="error" dir="auto">${esc(errText(e))}</p>`);
    } finally {
      busy = false; send.disabled = false; input.focus();
    }
  }

  // ------------------------------------------------------------------ follow-ups
  const FOLLOWUP_PROMPT = "What emails do I need to follow up on from the last 10 days? Check what I sent, to whom, and who hasn't answered yet.";

  /// The follow-up list under an assistant answer: who, what was asked, how long it has waited, Open / Dismiss.
  /// Only requests still waiting are shown (answered ones need nothing).
  function renderFollowups(row, f) {
    const bubble = row.querySelector(".bubble");
    const card = document.createElement("div");
    card.className = "fu-card";
    const items = (f.open || []).filter((i) => !i.status || i.status === "followup:open"); // older saved lists had tags
    const line = (i) => {
      const el = document.createElement("div");
      el.className = "fu-item";
      const days = i.days_waiting ?? 0;
      el.innerHTML = `<div class="fu-top"><span class="fu-who" dir="auto"></span>
          <span class="fu-wait" title="Waiting since ${esc(fmtWhen(i.sent_at, true))}">⏳ ${days === 0 ? "today" : days === 1 ? "1 day" : days + " days"}</span></div>
        <div class="fu-subj" dir="auto"></div><div class="fu-asked" dir="auto"></div><div class="fu-note" dir="auto"></div>
        <div class="fu-acts"><button type="button" class="ghost small" data-a="open">Open sent email</button>
          <button type="button" class="ghost small" data-a="dismiss" title="Hide from future follow-up lists">Dismiss</button></div>`;
      el.querySelector(".fu-who").textContent = (i.to || []).join("، ");
      el.querySelector(".fu-subj").textContent = i.subject;
      el.querySelector(".fu-asked").textContent = i.asked;
      const notes = [];
      if (i.you_chased_on) notes.push(`You followed up on ${fmtWhen(i.you_chased_on)}`);
      if (i.others_replied) notes.push(`Others wrote: ${i.others_replied.join("، ")}`);
      el.querySelector(".fu-note").textContent = notes.join(" · ");
      el.querySelector("[data-a=open]").addEventListener("click", () => openEmail(i.id));
      el.querySelector("[data-a=dismiss]").addEventListener("click", async () => {
        try {
          const r = await invoke("dismiss_followup", { id: i.id });
          el.remove(); updateFooter(r.dismissed_count);
          toastAction(`Dismissed “${i.subject}”`, "Undo", async () => {
            const back = await invoke("dismiss_followup", { id: i.id, dismissed: false });
            card.insertBefore(el, card.querySelector(".fu-foot")); updateFooter(back.dismissed_count);
          });
        } catch (e) { toast(errText(e), true); }
      });
      return el;
    };
    card.innerHTML = `<div class="fu-head">Waiting for an answer · last ${esc(f.window_days)} days · <b>${items.length}</b></div>`;
    if (!items.length) card.insertAdjacentHTML("beforeend", '<div class="fu-empty">Nothing waiting on anyone.</div>');
    items.forEach((i) => card.appendChild(line(i)));
    const foot = document.createElement("div");
    foot.className = "fu-foot";
    card.appendChild(foot);
    function updateFooter(n) {
      foot.innerHTML = n ? `${n} dismissed · <button type="button" class="linkish">Restore all</button>` : "";
      foot.querySelector("button")?.addEventListener("click", async () => {
        try { await invoke("restore_followups"); updateFooter(0); toast("Restored. Ask for follow-ups again to see them."); }
        catch (e) { toast(errText(e), true); }
      });
    }
    updateFooter(f.dismissed_count || 0);
    bubble.appendChild(card);
    scroller.scrollTop = scroller.scrollHeight;
  }

  /// A toast with one action button (e.g. Undo).
  function toastAction(text, label, fn, bad) {
    toast(text, bad);
    const t = $("toast");
    if (bad) { clearTimeout(toastTimer); toastTimer = setTimeout(() => { t.hidden = true; }, 15000); }
    const b = document.createElement("button");
    b.type = "button"; b.textContent = label; b.className = "toast-btn";
    b.addEventListener("click", () => { t.hidden = true; fn().catch((e) => toast(errText(e), true)); });
    t.appendChild(b);
  }

  $("followup-btn").addEventListener("click", () => ask(FOLLOWUP_PROMPT, true));

  function autosize() {
    input.style.height = "auto";
    input.style.height = Math.min(input.scrollHeight + 2, 180) + "px";
    input.classList.toggle("scroll", input.scrollHeight > 180);
  }
  $("form").addEventListener("submit", (e) => { e.preventDefault(); ask(input.value); });
  input.addEventListener("input", autosize);
  input.addEventListener("keydown", (e) => { if (e.key === "Enter" && !e.shiftKey && !e.isComposing) { e.preventDefault(); ask(input.value); } });
  document.addEventListener("click", (e) => {
    const chip = e.target.closest(".chip");
    if (chip) return chip.dataset.prefill ? prefill(chip.dataset.prefill) : ask(chip.textContent);
    const ref = e.target.closest(".ref[data-ref]");
    if (ref) openEmail(ref.dataset.ref);
  });

  // ------------------------------------------------------------------ voice input
  // 🎤 records the microphone; the page converts the recording to 16 kHz mono WAV and Rust has the engine chosen
  // in Settings → Voice input (an Ollama server or Google Gemini) turn it into text, which goes into the box (or
  // is sent at once, per Settings). Nothing is saved.
  const mic = $("mic"), voiceStatus = $("voice-status");
  const MAX_REC_SECS = 180;
  let rec = null, transcribing = false;

  function applyVoice(pub) {
    const on = !(pub && pub.voice && pub.voice.engine === "off");
    mic.hidden = !on; $("hint-mic").hidden = !on;
    if (!on && rec) stopRecording(true);
  }

  /// state: "idle", "rec" (recording) or "busy" (transcribing).
  function voiceUi(state, text) {
    mic.classList.toggle("rec", state === "rec");
    mic.classList.toggle("busy", state === "busy");
    mic.setAttribute("aria-pressed", String(state === "rec"));
    mic.disabled = state === "busy";
    mic.title = state === "rec" ? "Stop and turn it into text (Ctrl+Space)" : "Speak instead of typing (Ctrl+Space): Arabic, English or both";
    $("hint").hidden = state !== "idle";
    voiceStatus.hidden = state === "idle";
    voiceStatus.classList.toggle("busy", state === "busy");
    if (text != null) voiceStatus.textContent = text;
    if (state !== "rec") mic.style.removeProperty("--lvl");
  }

  // What blocks the microphone (from Windows' privacy switches, see mic_privacy) and how to fix it.
  const PRIVACY_TEXT = {
    policy: ["Your organisation's policy blocks apps from using the microphone.", "Ask your IT department to allow it."],
    device: ["Microphone access is off for this PC.",
      "An administrator must turn on “Microphone access” in Windows Settings → Privacy & security → Microphone."],
    user: ["Microphone access is off for your Windows account.",
      "Turn on “Microphone access” in Windows Settings → Privacy & security → Microphone."],
    desktop_apps: ["“Let desktop apps access your microphone” is off.",
      "Inbox Chat is a desktop app: turn that switch on (Windows Settings → Privacy & security → Microphone, near the end of the page). " +
      "Teams and other Microsoft Store apps have their own switches, which is why they can still work."],
  };

  function micErrorText(e, privacy) {
    const n = e && e.name, detail = e && e.message ? ` (${e.message})` : "";
    if (n === "NotAllowedError" || n === "SecurityError") {
      const k = privacy && privacy.blocked_by && privacy.blocked_by[0];
      if (k) return `Windows blocks the microphone: ${PRIVACY_TEXT[k][0]} ${PRIVACY_TEXT[k][1]}`;
      return `The microphone was refused${detail}. Windows' privacy switches allow it, so security software (an antivirus "microphone protection") ` +
        "or a policy of your organisation may block it. Ask IT if this continues.";
    }
    if (n === "NotFoundError" || n === "OverconstrainedError")
      return "No microphone found. Connect one (or a headset), check that it is enabled in Windows' sound settings, and try again.";
    if (n === "NotReadableError" || n === "AbortError")
      return `Windows could not start the microphone${detail}. Another app may be holding it, or its driver failed: close the other app, or unplug and reconnect the microphone.`;
    return "Could not start the microphone: " + errText(e);
  }

  /// The microphone chosen in Microphone check, on this PC ("" = Windows' default microphone).
  const MIC_KEY = "micDevice";
  function audioConstraints(deviceId) {
    const a = { channelCount: 1, echoCancellation: true, noiseSuppression: true, autoGainControl: true };
    if (deviceId) a.deviceId = { exact: deviceId };
    return { audio: a };
  }
  async function openMic() {
    const id = store.get(MIC_KEY, "");
    try { return await navigator.mediaDevices.getUserMedia(audioConstraints(id)); }
    catch (e) {
      if (!id || !(e.name === "OverconstrainedError" || e.name === "NotFoundError")) throw e;
      store.set(MIC_KEY, ""); // that microphone is gone: fall back to Windows' default
      toast("The microphone chosen in Microphone check is not connected: using Windows' default microphone.");
      return navigator.mediaDevices.getUserMedia(audioConstraints(""));
    }
  }
  async function micFailed(e) {
    let privacy = null;
    if (e && (e.name === "NotAllowedError" || e.name === "SecurityError")) privacy = await invoke("mic_privacy").catch(() => null);
    toastAction(micErrorText(e, privacy), "Microphone check…", async () => openMicCheck(), true);
  }

  const clock = (s) => `${Math.floor(s / 60)}:${String(Math.floor(s % 60)).padStart(2, "0")}`;

  async function startRecording() {
    if (rec || transcribing) return;
    if (!navigator.mediaDevices || !window.MediaRecorder) { toast("Voice input isn't available in this window.", true); return; }
    let stream;
    try {
      stream = await openMic();
    } catch (e) { micFailed(e); return; }
    if (rec) { stream.getTracks().forEach((t) => t.stop()); return; } // a second click while the microphone was starting
    const type = MediaRecorder.isTypeSupported("audio/webm;codecs=opus") ? "audio/webm;codecs=opus" : "";
    const recorder = new MediaRecorder(stream, type ? { mimeType: type } : undefined);
    const ctx = new AudioContext();
    const analyser = ctx.createAnalyser();
    analyser.fftSize = 1024;
    ctx.createMediaStreamSource(stream).connect(analyser);
    const r = rec = { stream, recorder, ctx, chunks: [], started: performance.now(), cancelled: false, timer: 0 };
    recorder.ondataavailable = (e) => { if (e.data.size) r.chunks.push(e.data); };
    recorder.onstop = () => finishRecording(r);
    recorder.start();
    const buf = new Float32Array(analyser.fftSize);
    const tick = () => {
      analyser.getFloatTimeDomainData(buf);
      let sum = 0;
      for (const v of buf) sum += v * v;
      mic.style.setProperty("--lvl", Math.min(1, Math.sqrt(sum / buf.length) * 6).toFixed(2));
      const secs = (performance.now() - r.started) / 1000;
      voiceStatus.textContent = `● Listening ${clock(secs)} · 🎤 or Ctrl+Space to finish · Esc cancels`;
      if (secs >= MAX_REC_SECS) stopRecording(false);
    };
    r.timer = setInterval(tick, 100);
    voiceUi("rec");
    tick();
  }

  function stopRecording(cancel) {
    const r = rec;
    if (!r) return;
    rec = null;
    r.cancelled = cancel;
    clearInterval(r.timer);
    try { if (r.recorder.state !== "inactive") r.recorder.stop(); } catch (_) { /* already stopped */ }
    r.stream.getTracks().forEach((t) => t.stop()); // releases the microphone (Windows' indicator goes off)
    r.ctx.close().catch(() => {});
    if (cancel) voiceUi("idle");
  }

  async function finishRecording(r) {
    if (r.cancelled) return;
    if (!r.chunks.length) { voiceUi("idle"); toast("That was too short. Click 🎤, speak, then click it again.", true); return; }
    transcribing = true;
    voiceUi("busy", "Turning your words into text…");
    try {
      const wav = await toWav16k(new Blob(r.chunks, { type: r.recorder.mimeType }));
      const res = await invoke("transcribe", { audio: base64(wav) });
      const text = (res.text || "").trim();
      if (!text) { toast("I didn't catch anything. Try again a little closer to the microphone."); return; }
      const before = input.value.trimEnd();
      input.value = before ? `${before} ${text}` : text;
      autosize();
      input.focus();
      input.setSelectionRange(input.value.length, input.value.length);
      if (res.auto_send && !busy) ask(input.value);
    } catch (e) {
      toastAction(errText(e), "Voice settings…", async () => openSettings("s-voice"), true);
    } finally {
      transcribing = false;
      voiceUi("idle");
    }
  }

  /// A recording the WebView can decode → 16 kHz mono 16-bit PCM WAV, the format sent for transcription.
  async function toWav16k(blob) {
    const ac = new AudioContext();
    let audio;
    try { audio = await ac.decodeAudioData(await blob.arrayBuffer()); }
    catch (_) { throw new Error("The recording could not be read. Try again."); }
    finally { ac.close().catch(() => {}); }
    const rate = 16000;
    const off = new OfflineAudioContext(1, Math.max(1, Math.ceil(audio.duration * rate)), rate); // mixes down to mono
    const src = off.createBufferSource();
    src.buffer = audio; src.connect(off.destination); src.start();
    const pcm = (await off.startRendering()).getChannelData(0);
    const view = new DataView(new ArrayBuffer(44 + pcm.length * 2));
    const ascii = (at, s) => { for (let i = 0; i < s.length; i++) view.setUint8(at + i, s.charCodeAt(i)); };
    ascii(0, "RIFF"); view.setUint32(4, 36 + pcm.length * 2, true); ascii(8, "WAVEfmt ");
    view.setUint32(16, 16, true); view.setUint16(20, 1, true); view.setUint16(22, 1, true); // PCM, mono
    view.setUint32(24, rate, true); view.setUint32(28, rate * 2, true); view.setUint16(32, 2, true); view.setUint16(34, 16, true);
    ascii(36, "data"); view.setUint32(40, pcm.length * 2, true);
    for (let i = 0; i < pcm.length; i++) view.setInt16(44 + i * 2, Math.max(-1, Math.min(1, pcm[i])) * 0x7fff, true);
    return new Uint8Array(view.buffer);
  }

  function base64(bytes) {
    let s = "";
    for (let i = 0; i < bytes.length; i += 0x8000) s += String.fromCharCode.apply(null, bytes.subarray(i, i + 0x8000));
    return btoa(s);
  }

  // ------------------------------------------------------------------ microphone check (Settings → Voice input)
  // Windows' privacy switches (read by Rust), the microphone to use (saved on this PC only) and a 5-second sound
  // test. The test only measures the level: nothing is recorded or sent.
  const mdlg = $("micdlg");
  let micTest = null;

  async function showPrivacy() {
    const ul = $("mic-privacy");
    let p;
    try { p = await invoke("mic_privacy"); } catch (e) { ul.replaceChildren(); return null; }
    const item = (cls, mark, text) => {
      const li = document.createElement("li");
      const m = document.createElement("span"); m.className = cls; m.textContent = mark;
      const t = document.createElement("span"); t.textContent = text;
      li.append(m, t); return li;
    };
    ul.replaceChildren(...(p.blocked_by.length
      ? p.blocked_by.map((k) => item("bad", "✖", `${PRIVACY_TEXT[k][0]} ${PRIVACY_TEXT[k][1]}`))
      : [item("ok", "✔", "Windows lets desktop apps such as Inbox Chat use the microphone.")]));
    return p;
  }

  async function listMics() {
    const sel = $("mic-device"), saved = store.get(MIC_KEY, "");
    let devs = [];
    try { devs = (await navigator.mediaDevices.enumerateDevices()).filter((d) => d.kind === "audioinput"); } catch (_) { /* none */ }
    const opts = [new Option("Windows' default microphone", "")];
    let n = 0, unnamed = false;
    for (const d of devs) {
      if (!d.deviceId || d.deviceId === "default") {
        if (d.label) opts[0].text = `Windows' default — ${d.label.replace(/^Default - /, "")}`;
        if (!d.label) unnamed = true;
        continue;
      }
      n++;
      if (!d.label) unnamed = true;
      const name = d.deviceId === "communications"
        ? `Windows' communications microphone — ${d.label.replace(/^Communications - /, "")}` : (d.label || `Microphone ${n}`);
      opts.push(new Option(name, d.deviceId));
    }
    if (saved && !devs.some((d) => d.deviceId === saved)) opts.push(new Option("The microphone chosen before (not connected now)", saved));
    sel.replaceChildren(...opts);
    sel.value = saved;
    $("mic-device-note").textContent = !devs.length ? "Windows reports no microphone. Connect one (or a headset), then open this window again."
      : unnamed ? "The names of your microphones appear after the first successful test."
      : "Teams may use a different microphone from Windows' default: if Teams works, choose the microphone it uses.";
  }

  function stopMicTest() {
    if (!micTest) return;
    clearInterval(micTest.timer);
    micTest.stream.getTracks().forEach((t) => t.stop());
    micTest.ctx.close().catch(() => {});
    micTest = null;
    $("mic-meter").firstElementChild.style.width = "0";
    $("mic-test").disabled = false;
  }

  async function testMic() {
    stopMicTest();
    const res = $("mic-result"), bar = $("mic-meter").firstElementChild;
    res.className = "mic-result"; res.textContent = "Listening for 5 seconds: say something…";
    $("mic-test").disabled = true;
    let stream;
    try { stream = await navigator.mediaDevices.getUserMedia(audioConstraints($("mic-device").value)); }
    catch (e) {
      $("mic-test").disabled = false;
      const p = await showPrivacy();
      res.className = "mic-result bad"; res.textContent = "✖ " + micErrorText(e, p);
      return;
    }
    const ctx = new AudioContext(), an = ctx.createAnalyser();
    an.fftSize = 1024;
    ctx.createMediaStreamSource(stream).connect(an);
    const buf = new Float32Array(an.fftSize), t0 = performance.now();
    const label = (stream.getAudioTracks()[0] || {}).label || "the microphone";
    let peak = 0;
    micTest = { stream, ctx, timer: setInterval(() => {
      an.getFloatTimeDomainData(buf);
      let s = 0;
      for (const v of buf) s += v * v;
      const lvl = Math.min(1, Math.sqrt(s / buf.length) * 6);
      peak = Math.max(peak, lvl);
      bar.style.width = (lvl * 100).toFixed(0) + "%";
      if (performance.now() - t0 < 5000) return;
      stopMicTest();
      const heard = peak > 0.08;
      res.className = "mic-result " + (heard ? "ok" : "bad");
      res.textContent = heard ? `✔ The microphone works: sound came through from “${label}”.`
        : `✖ No sound came through from “${label}”. Check that it isn't muted (a switch on the headset or a key on the keyboard), or choose another microphone above.`;
      listMics();
    }, 80) };
  }

  async function openMicCheck() {
    $("mic-result").textContent = "";
    if (!mdlg.open) mdlg.showModal();
    await Promise.all([showPrivacy(), listMics()]);
  }
  $("v-miccheck").addEventListener("click", openMicCheck);
  $("mic-test").addEventListener("click", testMic);
  $("mic-device").addEventListener("change", () => { store.set(MIC_KEY, $("mic-device").value); $("mic-result").textContent = ""; });
  document.querySelectorAll("[data-settings]").forEach((b) => b.addEventListener("click", () =>
    invoke("open_windows_settings", { page: b.dataset.settings }).catch((e) => toast(errText(e), true))));
  $("mic-help").addEventListener("click", () => { stopMicTest(); mdlg.close(); openHelp("troubleshooting.html#microphone"); });
  for (const id of ["close-mic", "mic-done"]) $(id).addEventListener("click", () => mdlg.close());
  mdlg.addEventListener("close", stopMicTest);

  mic.addEventListener("click", () => (rec ? stopRecording(false) : startRecording()));
  document.addEventListener("keydown", (e) => {
    if (mic.hidden || document.querySelector("dialog[open]")) return;
    if (e.ctrlKey && e.code === "Space" && !e.repeat) {
      e.preventDefault();
      if (rec) stopRecording(false); else startRecording();
    } else if (e.key === "Escape" && rec) {
      e.preventDefault();
      stopRecording(true);
      toast("Recording cancelled.");
    }
  });

  async function refreshConversations() {
    try { conversations = await invoke("list_conversations"); } catch (_) { conversations = []; }
    const sel = $("conv-select");
    sel.replaceChildren(new Option("New conversation", ""),
      ...conversations.map((c) => new Option(`${c.title}  ·  ${fmtWhen(c.updated)}`, c.id)));
    sel.value = conversationId || "";
    $("delete-chat").disabled = !conversationId;
  }

  async function openConversation(id) {
    if (busy) return;
    try {
      const conv = await invoke("load_conversation", { id });
      conversationId = id;
      thread.replaceChildren();
      for (const m of conv.messages) {
        if (m.role === "user") add("user", userHtml(m.text || "", m.viewing));
        else {
          const row = add("assistant", md(m.text || ""), m.steps);
          if (m.followups) renderFollowups(row, m.followups);
        }
      }
      if (!conv.messages.length) showEmpty();
      refreshConversations();
    } catch (e) { toast(errText(e), true); }
  }

  function newChat() {
    if (busy) return;
    conversationId = null;
    showEmpty();
    refreshConversations();
    input.focus();
  }
  $("conv-select").addEventListener("change", (e) => (e.target.value ? openConversation(e.target.value) : newChat()));
  $("new-chat").addEventListener("click", newChat);
  $("delete-chat").addEventListener("click", async () => {
    const c = conversations.find((x) => x.id === conversationId);
    if (!c || !confirm(`Delete the conversation "${c.title}"?\nThis removes the chat history only — not any emails or drafts.`)) return;
    await invoke("delete_conversation", { id: c.id }).catch((e) => toast(errText(e), true));
    newChat();
  });

  // ------------------------------------------------------------------ status
  /// Where mail goes with the chat provider: the service's name, or a custom server's address.
  const llmWhere = () => (llmInfo.provider === "custom" ? `your AI server (${llmInfo.host || "address not set"})` : llmInfo.label);

  function updatePrivacy() {
    const p = $("privacy");
    if (!p || !llmInfo) return;
    p.textContent = llmInfo.local
      ? `Reads ${onExchange() ? "your Exchange mailbox" : "Outlook on this PC"} with your local model. Replies go to Drafts and are never sent.`
      : `Emails the assistant reads are sent to ${llmWhere()}. Replies go to Drafts and are never sent.`;
  }

  async function health() {
    try {
      const h = await invoke("health");
      const set = (id, ok, title) => { const el = $(id); el.querySelector(".dot").className = "dot " + (ok ? "ok" : "bad"); el.title = title; };
      mailSource = h.source || "Outlook";
      $("st-outlook").querySelector(".lbl").textContent = mailSource;
      set("st-outlook", h.outlook.ok, (h.outlook.ok ? `${mailSource}: connected` : h.outlook.error) + " — click Mailbox to change");
      mailError = h.outlook.ok ? "" : h.outlook.error;
      const l = h.llm, el = $("st-llm");
      llmInfo = l; mailOk = h.outlook.ok;
      autofillState();
      set("st-llm", l.ok && l.model_installed, !l.ok ? l.error : (l.model_installed ? `${l.label} · ${l.model}` : `${l.label}: model ${l.model} not offered`));
      el.querySelector(".lbl").textContent = `${l.label} · ${l.model}`;
      el.querySelector(".cloud")?.remove();
      if (l.provider === "custom") {
        el.insertAdjacentHTML("beforeend", `<span class="cloud" title="Mail content is sent to ${esc(l.host || "your AI server")}">server</span>`);
      } else if (!l.local) {
        el.insertAdjacentHTML("beforeend", '<span class="cloud" title="Mail content is sent to this cloud service">cloud</span>');
      }
      updatePrivacy();
      const w = $("storage-warning");
      w.hidden = !h.storage_warning; w.textContent = h.storage_warning || "";
    } catch (_) { /* backend busy */ }
  }

  /// Show a tab of the dialog it belongs to (Settings, Profile); each dialog has its own tabs.
  function showTab(t) {
    if (!t) return;
    const box = t.closest("dialog");
    box.querySelectorAll(".tab").forEach((x) => { x.classList.toggle("active", x === t); x.setAttribute("aria-selected", String(x === t)); });
    box.querySelectorAll(".tabpane").forEach((p) => { p.hidden = p.id !== t.dataset.tab; });
    const body = box.querySelector(".panel-body");
    if (body) body.scrollTop = 0; // each tab starts at its top
    if (t.dataset.tab === "s-voice") loadVoiceModels();
  }

  // ------------------------------------------------------------------ settings panel
  // Three tabs: Chat model (the provider answering the chat, with its own temperature), Voice input (the
  // speech-to-text service, chosen separately) and General (your name, settings files). One Save for all.
  const dlg = $("settings");
  let saved = null, draft = null, currentProv = "ollama";
  const hostOf = (url) => String(url || "").replace(/^[a-z]+:\/\//i, "").split("/")[0];

  /// The chosen model: from the dropdown when the server's list is shown, else the text box.
  const currentModel = () => {
    const sel = $("f-model-select");
    return !sel.hidden && sel.value && sel.value !== "__other__" ? sel.value : $("f-model").value.trim();
  };
  const providerPatch = () => {
    const p = {
      url: $("f-url").value.trim(), model: currentModel(),
      use_proxy: $("f-proxy").checked, proxy_url: $("f-proxy-url").value.trim(),
      ...($("f-key").value.trim() ? { api_key: $("f-key").value.trim() } : {}),
    };
    // A fixed temperature (shown greyed out) is the service's, not this provider's own setting.
    const t = $("f-temp");
    if (!t.disabled && t.value !== "" && Number.isFinite(Number(t.value))) p.temperature = Number(t.value);
    // Custom LLM only: the most tokens its server takes in one prompt (empty = not known yet).
    if (currentProv === "custom") p.prompt_limit = Math.max(0, Math.round(Number($("f-limit").value) || 0));
    return p;
  };
  function stash() {
    const p = providerPatch();
    const d = { ...draft[currentProv], ...p, _key_typed: $("f-key").value };
    if (p.api_key) delete d.clear_api_key; else delete d.api_key;
    draft[currentProv] = d;
  }

  /// The temperature row for a rule from Rust: {fixed, max} or {fixed, value, note}.
  function applyTempRule(name, rule) {
    const t = $("f-temp"), help = $("temp-help"), label = saved.providers[name].label;
    if (rule && rule.fixed) {
      t.disabled = true; t.value = rule.value == null ? "" : rule.value; t.placeholder = rule.value == null ? "set by the service" : "";
      help.textContent = rule.note;
    } else {
      const max = (rule && rule.max) || 2;
      t.disabled = false; t.max = max; t.placeholder = ""; t.value = draft[name].temperature;
      help.textContent = `${label}'s own setting, from 0 to ${max}. Lower is more factual and consistent; 0.2 suits email work.`;
    }
  }
  // The rule depends on the model (GPT-5, Gemini 3 …), so it is asked again when the model changes.
  let ruleToken = 0;
  async function refreshTempRule() {
    const token = ++ruleToken, name = currentProv, model = currentModel();
    let rule;
    try { rule = await invoke("temperature_rule", { provider: name, model }); } catch (_) { return; }
    if (token !== ruleToken || name !== currentProv) return;
    stash();
    applyTempRule(name, rule);
  }

  function showProvider(name) {
    currentProv = name;
    const meta = saved.providers[name], d = draft[name];
    $("f-url").value = d.url; $("f-model").value = d.model;
    $("f-model-select").hidden = true; $("f-model").hidden = false; // until this provider's list loads
    $("f-proxy").checked = d.use_proxy; $("f-proxy-url").value = d.proxy_url || "";
    $("f-proxy-url").disabled = !d.use_proxy;
    $("f-key").value = d._key_typed || "";
    const hasKey = meta.has_api_key && !d.clear_api_key;
    // Custom LLM: an organisation's own OpenAI-compatible server, with no default address or model.
    const custom = name === "custom";
    $("row-key").hidden = !meta.needs_key;
    $("f-key").placeholder = hasKey ? `Saved (${meta.api_key_hint}) — type to replace`
      : custom ? "Paste your API key (leave empty if the server needs none)" : "Paste your API key";
    $("key-clear").hidden = !hasKey;
    $("key-help").textContent = ({
      openai: "From the OpenAI platform (platform.openai.com/api-keys).",
      anthropic: "From the Claude Console (platform.claude.com → API keys).",
      gemini: "From Google AI Studio (aistudio.google.com/apikey).",
      kimi: "From the Moonshot platform (platform.moonshot.ai).",
      custom: "From your AI platform, usually its portal or the team that runs it. It is sent to this server only.",
    })[name] || "";
    $("f-url").placeholder = custom ? "https://ai.example.com/v1/chat/completions" : "";
    $("url-default").hidden = custom;
    $("url-help").textContent = custom ? "The server's OpenAI-compatible address: the full chat endpoint (…/v1/chat/completions) " +
      "or its base (…/v1). Ask the team that runs it." : "";
    $("proxy-help").textContent = custom ? "Tick for a server on the internet reached through the corporate proxy; untick for a server on your own network."
      : meta.local ? "Leave off for a local or intranet Ollama server." : "Usually needed on the corporate network to reach the internet.";
    $("ollama-only").hidden = name !== "ollama";
    $("row-limit").hidden = !custom;
    $("f-limit").value = d.prompt_limit ? d.prompt_limit : "";
    $("cloud-warn").hidden = meta.local || custom;
    $("custom-warn").hidden = !custom;
    customHost();
    document.querySelectorAll(".cloud-name").forEach((n) => { n.textContent = meta.label; });
    $("test-result").textContent = ""; $("test-result").className = "test-result";
    // Set at once (a quick switch to another provider must not carry this value over), refined for the model.
    applyTempRule(name, d.model === meta.model ? meta.temperature_rule : null);
    refreshTempRule();
    voiceNote();
    loadModels();
  }

  /// The Custom LLM warning names the server mail goes to, as its address is typed.
  function customHost() {
    const h = hostOf($("f-url").value.trim());
    $("custom-host-en").textContent = h ? `the server at ${h}` : "the server whose address you enter below";
    const ar = $("custom-host-ar");
    if (h) {
      const b = document.createElement("bdi"); b.dir = "ltr"; b.textContent = h; // an LTR island in the Arabic line
      ar.replaceChildren("الخادم ", b);
    } else {
      ar.textContent = "الخادم الذي تُدخل عنوانه أدناه";
    }
  }
  $("f-url").addEventListener("input", () => { if (currentProv === "custom") customHost(); });

  // ---- voice input tab
  const vEngine = () => (document.querySelector('input[name="v-engine"]:checked') || {}).value || "gemini";
  const setVEngine = (v) => document.querySelectorAll('input[name="v-engine"]').forEach((r) => { r.checked = r.value === v; });
  const chatOllamaUrl = () => (currentProv === "ollama" ? $("f-url").value.trim() : draft.ollama.url) || saved.providers.ollama.default_url;
  const voiceServer = () => $("v-ourl").value.trim() || chatOllamaUrl();
  const currentVoiceModel = () => {
    const sel = $("v-omodel-select");
    return !sel.hidden && sel.value && sel.value !== "__other__" ? sel.value : $("v-omodel").value.trim();
  };

  /// Show the chosen engine's settings, where recordings go, and whether anything is missing.
  function voiceNote() {
    const engine = vEngine(), off = engine === "off";
    $("v-ollama").hidden = engine !== "ollama";
    $("v-gemini").hidden = engine !== "gemini";
    ["v-lang", "v-auto", "v-hints"].forEach((id) => { $(id).disabled = off; });
    // Gemini transcribes with the Gemini key, whichever provider answers the chat.
    const g = saved.providers.gemini, d = draft.gemini || {};
    const typed = currentProv === "gemini" ? $("f-key").value.trim() : d.api_key;
    const hasKey = !!typed || (g.has_api_key && !d.clear_api_key);
    $("v-model").placeholder = `Same as Google Gemini (${(currentProv === "gemini" ? currentModel() : d.model) || g.model})`;
    const note = $("v-key-note");
    note.textContent = hasKey ? "Uses your Google Gemini API key (Chat model tab → Google Gemini)."
      : "Needs a Google Gemini API key: in the Chat model tab select Google Gemini, paste the key, then select your chat provider again and Save.";
    note.className = "help block" + (hasKey ? "" : " warn-text");
    $("v-ourl").placeholder = chatOllamaUrl();
    const where = $("v-where");
    if (engine === "ollama") {
      where.className = "note";
      where.textContent = `Each recording goes only to the Ollama server at ${hostOf(voiceServer())} to be turned into text; ` +
        "the app doesn't save it. The text becomes your chat message.";
    } else if (engine === "gemini") {
      where.className = "warn";
      where.textContent = "Cloud service: each recording goes to Google Gemini to be turned into text, with your Gemini API key, " +
        "whichever provider answers the chat. The app doesn't save it. Check your data-classification policy before dictating about work mail.";
    } else {
      where.className = "note";
      where.textContent = "Voice input is off: the microphone button is hidden from the chat.";
    }
    $("voice-flag").hidden = !((engine === "gemini" && !hasKey) || (engine === "ollama" && !currentVoiceModel()));
  }

  // The Ollama models that take audio, from the voice server.
  let vModelsToken = 0;
  async function loadVoiceModels() {
    if (vEngine() !== "ollama") return;
    const token = ++vModelsToken, sel = $("v-omodel-select"), input = $("v-omodel"), out = $("v-oresult");
    const want = currentVoiceModel();
    out.textContent = "Loading the server's speech models…"; out.className = "test-result busy";
    try {
      const r = await invoke("voice_models", { patch: fullPatch() });
      if (token !== vModelsToken) return;
      if (!r.ok) throw new Error(r.error);
      if (!r.models.length) {
        sel.hidden = true; input.hidden = false; input.value = want;
        out.textContent = `Connected to ${hostOf(r.url)}, but none of its models takes audio. Ask whoever runs the server to pull ` +
          "one (for example gemma4:e2b), or type the model name.";
        out.className = "test-result bad";
        return;
      }
      sel.replaceChildren(...r.models.map((m) => new Option((r.labels && r.labels[m]) || m, m)));
      if (want && !r.models.includes(want)) sel.prepend(new Option(`${want} (not on this server)`, want));
      sel.append(new Option("Other… (type a name)", "__other__"));
      sel.value = want || r.models[0]; // none chosen yet: the first model that takes audio
      sel.hidden = false; input.hidden = true; input.value = sel.value;
      const ok = r.models.includes(sel.value), n = r.models.length;
      out.className = "test-result " + (ok ? "ok" : "bad");
      out.textContent = ok ? `Connected · ${n} model${n > 1 ? "s" : ""} on ${hostOf(r.url)} can turn speech into text.`
        : `"${sel.value}" isn't on this server. Pick one from the list.`;
    } catch (e) {
      if (token !== vModelsToken) return;
      sel.hidden = true; input.hidden = false; input.value = want;
      out.textContent = `Couldn't load the list from ${hostOf(voiceServer())} (${errText(e)}). Type the model name.`;
      out.className = "test-result bad";
    } finally {
      if (token === vModelsToken) voiceNote();
    }
  }
  document.querySelectorAll('input[name="v-engine"]').forEach((r) => r.addEventListener("change", () => { voiceNote(); loadVoiceModels(); }));
  $("v-omodel-select").addEventListener("change", (e) => {
    const other = e.target.value === "__other__";
    $("v-omodel").hidden = !other;
    if (other) { $("v-omodel").value = ""; $("v-omodel").focus(); } else { $("v-omodel").value = e.target.value; }
    voiceNote();
  });
  $("v-omodel").addEventListener("input", voiceNote);
  $("v-ourl").addEventListener("change", loadVoiceModels);
  $("v-ourl").addEventListener("input", voiceNote);
  $("v-orefresh").addEventListener("click", loadVoiceModels);
  $("f-key").addEventListener("input", voiceNote);

  // Fill the model dropdown from the provider's server (Ollama /api/tags, the others' /models).
  let modelsToken = 0;
  async function loadModels() {
    const token = ++modelsToken, sel = $("f-model-select"), input = $("f-model"), out = $("test-result");
    const want = currentModel() || draft[currentProv].model;
    const typeIt = (text, ok) => {
      sel.hidden = true; input.hidden = false; input.value = want || "";
      out.textContent = text; out.className = "test-result" + (ok === undefined ? "" : ok ? " ok" : " bad");
      refreshTempRule();
    };
    if (currentProv === "custom" && !$("f-url").value.trim()) {
      typeIt("Enter the server's address and API key: the model list then loads from the server.");
      return;
    }
    out.textContent = "Loading the model list from the server…"; out.className = "test-result";
    try {
      const h = await invoke("test_settings", { patch: fullPatch() });
      if (token !== modelsToken) return;
      if (h.ok && h.no_model_list) { // the chat endpoint answered, but there is no list to choose from
        typeIt("Connected, but this server doesn't list its models: type the model name.", true);
        return;
      }
      if (!h.ok || !h.models.length) throw new Error(h.ok ? "The server lists no models." : h.error);
      const models = [...h.models].sort((a, b) => a.localeCompare(b));
      sel.replaceChildren(...models.map((m) => new Option((h.model_labels && h.model_labels[m]) || m, m)));
      if (want && !models.includes(want)) sel.prepend(new Option(`${want} (not on this server)`, want));
      sel.append(new Option("Other… (type a name)", "__other__"));
      sel.value = want || models[0];
      sel.hidden = false; input.hidden = true; input.value = sel.value;
      out.className = "test-result " + (models.includes(sel.value) ? "ok" : "bad");
      out.textContent = models.includes(sel.value) ? `Connected · ${models.length} models on the server.`
        : `Connected, but "${sel.value}" isn't on this server. Pick one from the list.`;
    } catch (e) {
      if (token !== modelsToken) return;
      sel.hidden = true; input.hidden = false; input.value = want || "";
      out.textContent = `Couldn't load the model list (${errText(e)}). Type the model name.`; out.className = "test-result bad";
    }
    refreshTempRule();
  }
  $("f-model-select").addEventListener("change", (e) => {
    const other = e.target.value === "__other__";
    $("f-model").hidden = !other;
    if (other) { $("f-model").value = ""; $("f-model").focus(); } else { $("f-model").value = e.target.value; }
    refreshTempRule();
    voiceNote();
  });
  $("f-model").addEventListener("change", refreshTempRule);
  // Reload the list when anything that decides which server we talk to changes.
  ["f-url", "f-proxy-url", "f-key"].forEach((id) => $(id).addEventListener("change", () => { stash(); loadModels(); voiceNote(); }));
  $("f-proxy").addEventListener("change", () => { stash(); loadModels(); });
  function render() {
    const order = saved.order || Object.keys(saved.providers);
    $("providers").replaceChildren(...order.map((name) => [name, saved.providers[name]]).map(([name, p]) => {
      const lab = document.createElement("label");
      const where = p.local ? "local / intranet" : name === "custom" ? "your server" : "cloud";
      lab.innerHTML = `<input type="radio" name="provider" value="${esc(name)}"> ${esc(p.label)}<small>${where}</small>`;
      lab.querySelector("input").checked = name === currentProv;
      lab.querySelector("input").addEventListener("change", () => { stash(); showProvider(name); });
      return lab;
    }));
    $("f-ctx").value = saved.num_ctx; $("f-think").value = saved.think || "";
    $("f-user").value = saved.user_name || "";
    $("config-file").textContent = saved.config_file; $("config-file").title = saved.config_file;
    $("settings-msg").textContent = "";
    const v = saved.voice || {};
    setVEngine(v.engine || "gemini"); $("v-model").value = v.model || ""; $("v-lang").value = v.language || "auto";
    $("v-ourl").value = v.ollama_url || ""; $("v-omodel").value = v.ollama_model || "";
    $("v-omodel-select").hidden = true; $("v-omodel").hidden = false; $("v-oresult").textContent = "";
    $("v-auto").checked = !!v.auto_send; $("v-hints").checked = v.name_hints !== false;
    showProvider(currentProv);
    if (saved.load_error) { $("test-result").textContent = saved.load_error; $("test-result").className = "test-result bad"; }
  }
  function fullPatch() {
    stash();
    const providers = {};
    for (const [name, d] of Object.entries(draft)) { const { _key_typed, ...rest } = d; providers[name] = rest; }
    return { provider: currentProv, providers,
             num_ctx: Number($("f-ctx").value || 16384), think: $("f-think").value, user_name: $("f-user").value.trim(),
             voice: { engine: vEngine(), model: $("v-model").value.trim(), ollama_url: $("v-ourl").value.trim(),
                      ollama_model: currentVoiceModel(), language: $("v-lang").value,
                      auto_send: $("v-auto").checked, name_hints: $("v-hints").checked } };
  }
  /// Open Settings on a tab ("s-chat", "s-voice" or "s-general").
  async function openSettings(tab) {
    try { saved = await invoke("get_settings"); } catch (e) { toast("Could not load settings: " + errText(e), true); return; }
    currentProv = saved.provider;
    draft = Object.fromEntries(Object.entries(saved.providers).map(([n, p]) =>
      [n, { url: p.url, model: p.model, use_proxy: p.use_proxy, proxy_url: p.proxy_url || "", temperature: p.temperature,
            prompt_limit: p.prompt_limit || 0 }]));
    render();
    showTab(dlg.querySelector(`.tab[data-tab="${typeof tab === "string" ? tab : "s-chat"}"]`));
    dlg.showModal();
  }
  $("open-settings").addEventListener("click", () => openSettings());
  $("close-settings").addEventListener("click", () => dlg.close());
  $("cancel-settings").addEventListener("click", () => dlg.close());
  $("f-proxy").addEventListener("change", () => { $("f-proxy-url").disabled = !$("f-proxy").checked; });
  $("url-default").addEventListener("click", () => { $("f-url").value = saved.providers[currentProv].default_url; stash(); loadModels(); voiceNote(); });
  $("key-clear").addEventListener("click", () => {
    draft[currentProv].clear_api_key = true; $("f-key").value = ""; stash(); showProvider(currentProv);
    $("test-result").textContent = "The key will be deleted when you save."; $("test-result").className = "test-result";
  });
  $("test").addEventListener("click", () => { stash(); loadModels(); });
  $("settings-form").addEventListener("submit", async (e) => {
    e.preventDefault();
    const b = $("save-settings"); b.disabled = true;
    $("settings-msg").textContent = "";
    try { saved = await invoke("save_settings", { patch: fullPatch() }); dlg.close(); health(); applyVoice(saved); }
    catch (err) {
      const msg = errText(err);
      $("settings-msg").textContent = msg; // in the footer, seen from every tab
      if (/^voice|voice input/i.test(msg)) showTab(dlg.querySelector('.tab[data-tab="s-voice"]'));
      else if (/^custom llm/i.test(msg)) showTab(dlg.querySelector('.tab[data-tab="s-chat"]'));
    } finally { b.disabled = false; }
  });

  // ------------------------------------------------------------------ settings files (import / export)
  /// Pick a settings file and apply it. Returns true when something was imported.
  async function importSettings() {
    let r;
    try { r = await invoke("import_settings"); } catch (e) { toast(errText(e), true); return false; }
    if (!r) return false; // cancelled
    const parts = [r.llm && "LLM settings", r.profile && "profile", r.account && "Exchange mailbox settings"].filter(Boolean)
      .join(", ").replace(/, ([^,]*)$/, " and $1");
    const keys = r.api_keys ? ` (${r.api_keys} API key${r.api_keys > 1 ? "s" : ""})` : "";
    toast(`Imported ${parts}${keys}.${(r.notes || []).length ? " " + r.notes.join(" ") : ""}`);
    try { profileCache = await invoke("get_profile"); } catch (_) { /* ignore */ }
    if (dlg.open) { const tab = dlg.querySelector(".tab.active").dataset.tab; dlg.close(); openSettings(tab); }
    if (pdlg.open) fillProfile(profileCache);
    health();
    invoke("get_settings").then(applyVoice).catch(() => {});
    if (currentFolder) loadList(false);
    return true;
  }
  $("import-settings").addEventListener("click", importSettings);
  $("export-keys").addEventListener("change", () => {
    $("export-keys-help").classList.toggle("warn-text", $("export-keys").checked);
  });
  $("export-settings").addEventListener("click", async () => {
    const withKeys = $("export-keys").checked;
    if (withKeys && !confirm("The file will contain your API keys in plain text. Anyone with the file can use them. Continue?")) return;
    try {
      const path = await invoke("export_settings", { includeKeys: withKeys });
      if (path) toast(`Settings saved to ${path}` + (withKeys ? " (with API keys)." : " (without API keys)."));
    } catch (e) { toast(errText(e), true); }
  });

  // ------------------------------------------------------------------ profile dialog
  const pdlg = $("profile");
  const lines = (id) => $(id).value.split("\n").map((s) => s.trim()).filter(Boolean);
  const setLines = (id, arr) => { $(id).value = (arr || []).join("\n"); };
  let learnPoll = null;

  function lam(name) {
    name = name.trim();
    if (name.startsWith("ال")) return "لل" + name.slice(2);
    return /^[A-Za-z]/.test(name) ? "لـ " + name : "ل" + name;
  }
  function stylePreview() {
    const single = $("ps-single").value, font = $("ps-font").value.replace(/['";<>]/g, "");
    const arabic = /[؀-ۿ]/.test(single + $("ps-signoff").value) || $("ps-rtl").checked;
    const who = arabic ? "الأستاذ خالد" : "Sara";
    const greet = single.includes("ل{name}") ? single.replace("ل{name}", lam(who)) : single.replace("{name}", who);
    const body = arabic ? "نفيدكم بأنه تمت مراجعة الطلب، وسيتم الرد خلال يومين." : "Thank you, we have reviewed the request and will reply within two days.";
    const pv = $("ps-preview");
    pv.textContent = `${greet}\n\n${body}\n\n${$("ps-signoff").value}`;
    pv.style.fontFamily = `'${font}', Arial`; pv.style.fontSize = ($("ps-size").value || 14) + "pt";
    pv.dir = $("ps-rtl").checked ? "rtl" : "auto"; pv.style.textAlign = $("ps-rtl").checked ? "right" : "";
    pv.style.opacity = $("ps-enabled").checked ? 1 : 0.45;
  }
  ["ps-single", "ps-signoff", "ps-font", "ps-size", "ps-rtl", "ps-enabled"].forEach((id) => $(id).addEventListener("input", stylePreview));
  $("ps-font").addEventListener("change", stylePreview);

  /// The Font list: the fonts installed on this PC, A→Z. A saved font that isn't installed here (e.g. from an
  /// imported settings file) stays selectable, marked as such.
  let fontList = null;
  async function fillFonts(current) {
    if (!fontList) { try { fontList = await invoke("system_fonts"); } catch (_) { fontList = []; } }
    const sel = $("ps-font"), cur = (current || "").trim();
    const installed = fontList.find((n) => n.toLowerCase() === cur.toLowerCase());
    const opts = fontList.map((n) => new Option(n, n));
    if (cur && !installed) opts.unshift(new Option(`${cur} (not installed on this PC)`, cur));
    sel.replaceChildren(...opts);
    sel.value = installed || cur;
  }

  function fillProfile(pub) {
    const p = pub.profile;
    setLines("pf-names", p.my_names);
    $("pf-detected").textContent = pub.detected_name ? `Your mailbox says you are ${pub.detected_name}${pub.detected_email ? " <" + pub.detected_email + ">" : ""} — always included.` : "Mailbox not connected: your own name could not be detected yet.";
    setLines("pf-mentions", p.my_mentions);
    $("pf-title").value = p.job_title || ""; $("pf-dept").value = p.dept_name || "";
    setLines("pf-keywords", p.dept_keywords); setLines("pf-dls", p.dept_addresses);
    $("pf-bg").value = p.background || "";
    $("pf-lang").value = p.language || "";
    const s = p.style;
    $("ps-enabled").checked = s.enabled; $("ps-single").value = s.greeting_single; $("ps-multi").value = s.greeting_multi;
    $("ps-special").value = (s.special || []).map((x) => `${x.matches} = ${x.greeting}`).join("\n");
    $("ps-signoff").value = s.signoff; $("ps-size").value = s.font_size_pt; $("ps-rtl").checked = s.rtl;
    $("ps-instructions").value = s.instructions || "";
    $("pl-enabled").checked = p.learning.enabled; $("pl-auto").checked = p.learning.auto_suggest; $("pl-days").value = p.learning.days_back;
    $("pf-markread").checked = p.mark_read !== false;
    $("pf-autofill-msg").textContent = AUTOFILL_HELP;
    $("pf-autofill-msg").classList.remove("warn-text");
    document.querySelectorAll("#p-about .filled").forEach((el) => el.classList.remove("filled"));
    autofillState();
    stylePreview();
    fillFonts(s.font_family).then(stylePreview);
  }

  // "Fill in from my emails": the LLM suggests the About me & department fields from recent emails.
  const AUTOFILL_HELP = "The assistant reads your recent emails and suggests the fields below. Nothing is saved until you press Save.";
  let autofillBusy = false;
  function autofillState() {
    const b = $("pf-autofill");
    const llmOk = !!(llmInfo && llmInfo.ok && llmInfo.model_installed);
    b.disabled = autofillBusy || !llmOk || !mailOk;
    b.title = autofillBusy ? "Working…" : !llmOk ? "Connect an LLM first (Settings → Chat model): the button works only when one is connected."
      : !mailOk ? "The mailbox is not connected." : "Suggest these fields from your recent emails";
  }
  $("pf-autofill").addEventListener("click", async () => {
    if (llmInfo && !llmInfo.local && !confirm(`To fill in these fields, parts of about 40 recent emails (senders, recipients, subjects and the start of each body) are sent to ${llmWhere()}. Continue?`)) return;
    autofillBusy = true; autofillState();
    const msg = $("pf-autofill-msg");
    msg.classList.remove("warn-text");
    msg.textContent = "Reading your recent emails… this can take a minute.";
    try {
      const r = await invoke("profile_autofill");
      const f = r.fields, changed = [];
      const setText = (id, v) => { if (v && $(id).value.trim() !== v) { $(id).value = v; changed.push(id); } };
      const addLines = (id, arr) => {
        const have = lines(id), low = have.map((x) => x.toLowerCase());
        const add = (arr || []).filter((x) => !low.includes(x.toLowerCase()));
        if (add.length) { setLines(id, have.concat(add)); changed.push(id); }
      };
      addLines("pf-names", f.my_names); addLines("pf-mentions", f.my_mentions);
      setText("pf-title", f.job_title); setText("pf-dept", f.dept_name);
      addLines("pf-keywords", f.dept_keywords); addLines("pf-dls", f.dept_addresses);
      setText("pf-bg", f.background);
      document.querySelectorAll("#p-about .filled").forEach((el) => el.classList.remove("filled"));
      changed.forEach((id) => $(id).classList.add("filled"));
      msg.textContent = changed.length
        ? `Suggested from ${r.emails} emails by ${r.provider} · ${r.model}. The highlighted fields changed: check them, then press Save (Cancel keeps your profile as it was).`
        : `Read ${r.emails} emails: nothing new to suggest.`;
    } catch (e) {
      msg.textContent = errText(e); msg.classList.add("warn-text");
    } finally { autofillBusy = false; autofillState(); }
  });

  function collectProfile() {
    const base = profileCache.profile;
    return {
      ...base,
      my_names: lines("pf-names"), my_mentions: lines("pf-mentions"), job_title: $("pf-title").value.trim(),
      dept_name: $("pf-dept").value.trim(), dept_keywords: lines("pf-keywords"), dept_addresses: lines("pf-dls"),
      background: $("pf-bg").value,
      language: $("pf-lang").value.trim(),
      style: {
        enabled: $("ps-enabled").checked, greeting_single: $("ps-single").value.trim(), greeting_multi: $("ps-multi").value.trim(),
        special: lines("ps-special").map((l) => { const i = l.indexOf("="); return i < 0 ? null : { matches: l.slice(0, i).trim(), greeting: l.slice(i + 1).trim() }; }).filter(Boolean),
        signoff: $("ps-signoff").value.trim(), font_family: ($("ps-font").value || base.style.font_family).trim(), font_size_pt: Number($("ps-size").value || 14), rtl: $("ps-rtl").checked,
        instructions: $("ps-instructions").value.trim(),
      },
      learning: { ...base.learning, enabled: $("pl-enabled").checked, auto_suggest: $("pl-auto").checked, days_back: Number($("pl-days").value || 365) },
      mark_read: $("pf-markread").checked,
    };
  }

  async function refreshLearn() {
    try {
      const s = await invoke("learning_status");
      const last = s.last ? (s.last.error ? ` · last run ${s.last.at}: ${s.last.error}` : ` · last run ${s.last.at}`) : "";
      $("pl-status").textContent = s.running
        ? `Learning… ${s.scanned} sent items read so far. ${s.examples} replies learned, ${s.contacts} correspondents.`
        : `Learned from ${s.examples} of your replies · knows ${s.contacts} correspondents${last}.`;
      clearTimeout(learnPoll);
      if (pdlg.open) learnPoll = setTimeout(refreshLearn, s.running ? 1500 : 5000);
    } catch (e) { $("pl-status").textContent = errText(e); }
  }

  document.querySelectorAll(".tab").forEach((t) => t.addEventListener("click", () => showTab(t)));
  $("open-profile").addEventListener("click", async () => {
    try { profileCache = await invoke("get_profile"); } catch (e) { toast(errText(e), true); return; }
    fillProfile(profileCache); $("profile-msg").textContent = "";
    pdlg.showModal(); refreshLearn();
  });
  $("close-profile").addEventListener("click", () => pdlg.close());
  $("cancel-profile").addEventListener("click", () => pdlg.close());

  $("pl-now").addEventListener("click", async () => { try { await invoke("learn_now"); setTimeout(refreshLearn, 500); } catch (e) { toast(errText(e), true); } });
  $("pl-forget").addEventListener("click", async () => {
    if (!confirm("Delete the replies learned from Sent Items and the saved suggestions? Your emails are not affected.")) return;
    try { await invoke("forget_learning"); refreshLearn(); } catch (e) { toast(errText(e), true); }
  });
  $("profile-form").addEventListener("submit", async (e) => {
    e.preventDefault();
    try {
      profileCache = await invoke("save_profile", { profile: collectProfile() });
      pdlg.close(); toast("Profile saved.");
      if (currentFolder) loadList(false);
    } catch (err) { $("profile-msg").textContent = errText(err); $("profile-msg").style.color = "var(--bad)"; }
  });

  // ------------------------------------------------------------------ first start of a new installation
  const wdlg = $("welcome");
  const welcomeDone = () => { invoke("welcome_done").catch(() => {}); wdlg.close(); };
  $("welcome-later").addEventListener("click", welcomeDone);
  $("welcome-setup").addEventListener("click", () => { welcomeDone(); openSettings(); });
  $("welcome-exchange").addEventListener("click", () => { welcomeDone(); openMailbox("exchange"); });
  $("welcome-import").addEventListener("click", async () => {
    if (await importSettings()) wdlg.close();
  });
  wdlg.addEventListener("cancel", () => invoke("welcome_done").catch(() => {}));

  // ------------------------------------------------------------------ mailbox: classic Outlook or Exchange (EWS)
  const mbdlg = $("mailboxdlg");
  const PORTS = { tls: 443, tls_trusted: 443, none: 80 };
  let mbInfo = null, mbBusy = false, mailError = "";
  const mbSource = () => (document.querySelector('input[name="mb-source"]:checked') || {}).value || "outlook";
  const mbForm = () => ({
    email: $("mb-email").value.trim(), username: $("mb-user").value.trim(), server: $("mb-server").value.trim(),
    port: Number($("mb-port").value) || PORTS[$("mb-security").value], security: $("mb-security").value, auth: $("mb-auth").value,
  });
  /// The EWS address the backend will use (as Account::endpoint builds it).
  function mbUrl(f) {
    const rest = f.server.replace(/^https?:\/\//i, "");
    if (!rest) return "";
    const i = rest.search(/[/?#]/);
    const hostport = i < 0 ? rest : rest.slice(0, i);
    let path = i < 0 ? "" : rest.slice(i).split(/[?#]/)[0];
    if (!path || path === "/") path = "/EWS/Exchange.asmx";
    const m = hostport.match(/^(.*):(\d+)$/), host = (m ? m[1] : hostport).toLowerCase(), port = m ? Number(m[2]) : f.port;
    const secure = f.security !== "none", dflt = secure ? 443 : 80;
    return `${secure ? "https" : "http"}://${host}${port === dflt ? "" : ":" + port}${path}`;
  }
  const fingerprint = (hex) => (hex || "").toUpperCase().match(/.{1,2}/g)?.join(":") || "";
  function mbResult(text, kind) {
    const r = $("mb-result");
    r.textContent = text || "";
    r.className = "test-result" + (kind ? " " + kind : "");
  }
  function mbView() {
    const a = mbInfo.account, ex = mbSource() === "exchange", f = mbForm();
    $("mb-outlook").hidden = ex; $("mb-exchange").hidden = !ex;
    const pw = f.auth === "password";
    $("mb-row-user").hidden = !pw; $("mb-row-password").hidden = !pw;
    const sameLogin = a.server.trim() === f.server && a.port === f.port && (a.username || a.email) === (f.username || f.email);
    const saved = a.has_password && sameLogin;
    $("mb-password").placeholder = saved ? "•••••••• (saved)" : "";
    $("mb-password-help").textContent = saved ? "Leave blank to use the saved password. It is stored encrypted for your Windows account only."
      : "Saved encrypted for your Windows account only, never in settings files.";
    const pinned = a.pinned_sha256 && a.server.trim() === f.server && a.port === f.port;
    $("mb-security-help").textContent = f.security === "tls_trusted"
      ? (pinned ? `Trusted certificate, SHA-256 ${fingerprint(a.pinned_sha256)}` : "Sign in to see the server's certificate and decide whether to trust it.")
      : f.security === "none" ? "Mail travels unencrypted on the network. The app never sends a password in plain text." : "";
    $("mb-url").textContent = ex && f.server ? `EWS address: ${mbUrl(f)}` : "";
    const outlookActive = mbInfo.active === "Outlook";
    $("mb-forget-row").hidden = ex || !a.has_password;
    $("mb-apply").textContent = ex ? "Sign in" : (outlookActive ? "Done" : "Use Outlook");
    $("mb-apply").disabled = mbBusy || mbInfo.demo;
  }
  function mbActive() {
    const a = mbInfo.account, el = $("mb-active");
    if (mbInfo.demo) { el.textContent = "Demo mode: the sample mailbox is in use. Start the app without --demo to connect a mailbox."; return; }
    const who = mbInfo.active === "Exchange" && (a.display_name || a.email) ? ` — ${a.display_name || a.email}` : "";
    el.innerHTML = `<span class="dot ${mailError ? "bad" : "ok"}"></span>In use now: <strong>${esc(mbInfo.active)}</strong>${esc(who)}`
      + (mailError ? ` · <span class="bad-text">${esc(mailError)}</span>` : "");
  }
  async function openMailbox(source) {
    try { mbInfo = await invoke("get_mailbox"); } catch (e) { toast(errText(e), true); return; }
    const a = mbInfo.account;
    const src = source || (mbInfo.active === "Exchange" || a.source === "exchange" ? "exchange" : "outlook");
    document.querySelector(`input[name="mb-source"][value="${src}"]`).checked = true;
    $("mb-email").value = a.email; $("mb-user").value = a.username; $("mb-server").value = a.server;
    $("mb-security").value = a.security; $("mb-port").value = a.port; $("mb-auth").value = a.auth;
    $("mb-password").value = ""; $("mb-forget").checked = false;
    $("mb-cert").hidden = true; mbResult("");
    mbActive(); mbView();
    if (!mbdlg.open) mbdlg.showModal();
    if (src === "exchange") (a.email ? (a.server ? $("mb-password") : $("mb-server")) : $("mb-email")).focus();
  }
  /// The mail source changed: start again from the new mailbox's folders.
  function afterSwitch() {
    folderData = []; currentFolder = null; selectedId = null; current = null; ++readToken; ++listToken;
    $("message-list").replaceChildren(); $("list-title").textContent = "";
    $("reader").innerHTML = '<div class="placeholder">Select an email to read it.</div>';
    setContext(null);
    loadFolders(true); health();
  }
  function showCert(c) {
    $("mb-cert-problem").textContent = c.problem || "it is not trusted";
    $("mb-cert-host").textContent = c.host || "";
    $("mb-cert-subject").textContent = c.subject || "—";
    $("mb-cert-issuer").textContent = c.issuer || "—";
    $("mb-cert-dates").textContent = [c.not_before, c.not_after].filter(Boolean).join(" → ") || "—";
    $("mb-cert-sha").textContent = fingerprint(c.sha256);
    $("mb-cert").dataset.sha = c.sha256 || "";
    $("mb-cert-yes").disabled = !c.sha256;
    $("mb-cert").hidden = false;
    mbResult("");
    $("mb-cert").scrollIntoView({ block: "nearest" });
  }
  /// One sign-in attempt, only when the user asks: a refused password is never tried again by itself.
  async function mbConnect(trust) {
    if (mbBusy) return;
    mbBusy = true; mbView(); $("mb-cert").hidden = true;
    mbResult("Signing in…", "busy");
    try {
      const args = { account: mbForm() };
      const pw = $("mb-password").value;
      if (pw && mbForm().auth === "password") args.password = pw;
      if (trust) args.trust = trust;
      const r = await invoke("mailbox_connect", args);
      if (r.ok) {
        $("mb-password").value = "";
        mbdlg.close();
        toast(`Connected to Exchange as ${r.display_name ? `${r.display_name} <${r.email}>` : r.email}.`);
        afterSwitch();
      } else if (r.certificate) {
        showCert(r.certificate);
      } else {
        mbResult(r.error, "bad");
        if (r.auth) {
          $("mb-password").value = "";
          if (r.password_forgotten) mbInfo.account.has_password = false;
        }
      }
    } catch (e) { mbResult(errText(e), "bad"); }
    finally { mbBusy = false; mbView(); }
  }
  $("open-mailbox").addEventListener("click", () => openMailbox());
  $("st-outlook").addEventListener("click", () => openMailbox());
  $("close-mailbox").addEventListener("click", () => mbdlg.close());
  $("mb-cancel").addEventListener("click", () => mbdlg.close());
  $("mb-help").addEventListener("click", () => { mbdlg.close(); openHelp("config.html#mailbox"); });
  document.querySelectorAll('input[name="mb-source"]').forEach((r) => r.addEventListener("change", () => { mbResult(""); mbView(); }));
  ["mb-email", "mb-user", "mb-server", "mb-port", "mb-auth"].forEach((id) => $(id).addEventListener("input", mbView));
  $("mb-server").addEventListener("change", () => {
    // A pasted address chooses the security: http:// → not encrypted, https:// → HTTPS.
    const v = $("mb-server").value.trim(), sec = $("mb-security");
    if (/^http:\/\//i.test(v) && sec.value !== "none") { sec.value = "none"; sec.dispatchEvent(new Event("change")); }
    if (/^https:\/\//i.test(v) && sec.value === "none") { sec.value = "tls"; sec.dispatchEvent(new Event("change")); }
  });
  $("mb-security").addEventListener("change", (e) => {
    const port = $("mb-port"), old = Number(port.value);
    if (!old || old === 443 || old === 80) port.value = PORTS[e.target.value];
    mbView();
  });
  $("mb-cert-no").addEventListener("click", () => { $("mb-cert").hidden = true; mbResult("Not connected: the certificate was not trusted.", "bad"); });
  $("mb-cert-yes").addEventListener("click", () => mbConnect($("mb-cert").dataset.sha));
  $("mailbox-form").addEventListener("submit", async (e) => {
    e.preventDefault();
    if (mbSource() === "exchange") return mbConnect();
    if (mbInfo.active === "Outlook" && !$("mb-forget").checked) { mbdlg.close(); return; }
    try {
      await invoke("mailbox_use_outlook", { forgetPassword: $("mb-forget").checked });
      const switched = mbInfo.active !== "Outlook";
      mbdlg.close();
      toast(switched ? "Using classic Outlook on this PC." : "The saved Exchange password was deleted.");
      if (switched) afterSwitch();
    } catch (err) { mbResult(errText(err), "bad"); }
  });

  // ------------------------------------------------------------------ help (ui/help/*.html English, ui/help/ar/*.html Arabic)
  const hdlg = $("help");
  const hframe = $("help-frame");
  let helpInfo = null; // app_info: data_file, demo
  /// The language last read in Help; before that, Arabic if the Profile language is Arabic.
  function helpLang() {
    const saved = store.get("helpLang", "");
    if (saved === "ar" || saved === "en") return saved;
    const lang = (profileCache && profileCache.profile && profileCache.profile.language) || "";
    return /arab|عرب/i.test(lang) ? "ar" : "en";
  }
  function helpFooter(ar) {
    const file = helpInfo && helpInfo.data_file;
    $("help-data-label").textContent = ar ? "ملف بياناتك:" : "Your data file:";
    $("help-copy").textContent = ar ? "نسخ المسار" : "Copy path";
    $("help-copy").hidden = !file;
    $("help-data").classList.toggle("msg", !file);
    $("help-data").textContent = file || (helpInfo && helpInfo.demo
      ? (ar ? "لا يوجد — الوضع التجريبي لا يحفظ شيئاً" : "none — demo mode saves nothing")
      : (ar ? "لا يوجد — تعذّر فتح ملف التخزين (راجع الشريط الأصفر)" : "none — storage could not be opened (see the banner)"));
  }
  function openHelp(page) {
    if (page || !hframe.getAttribute("src")) hframe.setAttribute("src", `help/${helpLang() === "ar" ? "ar/" : ""}${page || "index.html"}`);
    if (!hdlg.open) hdlg.showModal();
  }
  $("open-help").addEventListener("click", () => openHelp());
  $("close-help").addEventListener("click", () => hdlg.close());
  document.addEventListener("keydown", (e) => {
    if (e.key === "F1") { e.preventDefault(); if (!document.querySelector("dialog[open]")) openHelp(); }
  });
  // The help pages have no scripts: web links open in the browser, Esc closes, F1 does nothing inside.
  hframe.addEventListener("load", () => {
    let doc;
    try { doc = hframe.contentDocument; } catch (_) { return; }
    if (!doc) return;
    const ar = (doc.documentElement.lang || "").startsWith("ar");
    store.set("helpLang", ar ? "ar" : "en");
    helpFooter(ar);
    doc.addEventListener("click", (e) => {
      const a = e.target.closest && e.target.closest("a[href]");
      if (a && /^https?:/i.test(a.getAttribute("href"))) {
        e.preventDefault();
        invoke("open_url", { url: a.href }).catch((er) => toast(errText(er), true));
      }
    });
    doc.addEventListener("keydown", (e) => {
      if (e.key === "Escape") hdlg.close();
      if (e.key === "F1") e.preventDefault();
    });
  });
  $("help-copy").addEventListener("click", () => {
    const path = $("help-data").textContent;
    const ar = helpLang() === "ar";
    navigator.clipboard.writeText(path).then(() => toast(ar ? "تم نسخ المسار." : "Path copied."))
      .catch(() => toast(ar ? "حدّد المسار واضغط Ctrl+C." : "Select the path and press Ctrl+C.", true));
  });

  // ------------------------------------------------------------------ start
  invoke("get_profile").then((p) => { profileCache = p; }).catch(() => {});
  invoke("get_settings").then(applyVoice).catch(() => {});
  invoke("app_info").then((i) => {
    document.title = `Inbox Chat ${i.version}${i.demo ? " — demo" : ""}`;
    $("help-version").textContent = `Inbox Chat ${i.version}`;
    helpInfo = i; helpFooter(helpLang() === "ar");
    if (i.first_run) wdlg.showModal();
  }).catch(() => {});
  showEmpty();
  refreshConversations();
  health();
  loadFolders(true);
})();
