(() => {
  const post = globalThis.__wazzupPost;
  if (typeof post !== "function") {
    return;
  }
  delete globalThis.__wazzupPost;

  const hidden = (value) => ({ value, writable: true, configurable: true, enumerable: false });
  const send = (message) => post(JSON.stringify(message));

  const sharedRegistry = () => {
    let owner = globalThis;
    try {
      if (globalThis.top && globalThis.top.location.origin === globalThis.location.origin) {
        owner = globalThis.top;
      }
    } catch (_) {
      owner = globalThis;
    }
    if (!owner.__wazzupRegistry) {
      Object.defineProperty(owner, "__wazzupRegistry", hidden({ live: new Map(), sequence: 0 }));
      Object.defineProperty(owner, "__wazzupActivate", hidden((id) => owner.__wazzupRegistry.live.get(id)?.()));
    }
    return owner.__wazzupRegistry;
  };
  const registry = sharedRegistry();

  class DesktopNotification extends EventTarget {
    #id;

    constructor(title, options = {}) {
      super();
      this.#id = ++registry.sequence;
      this.title = String(title ?? "");
      this.body = String(options.body ?? "");
      this.tag = String(options.tag ?? "");
      this.icon = String(options.icon ?? "");
      this.data = options.data ?? null;
      this.silent = Boolean(options.silent);
      this.onclick = null;
      this.onclose = null;
      this.onshow = null;
      this.onerror = null;
      registry.live.set(this.#id, () => this.#raise("click"));
      send({ kind: "notification", id: this.#id, title: this.title, body: this.body });
      queueMicrotask(() => this.#raise("show"));
    }

    static get permission() {
      return "granted";
    }

    static get maxActions() {
      return 0;
    }

    static requestPermission(callback) {
      if (typeof callback === "function") {
        callback("granted");
      }
      return Promise.resolve("granted");
    }

    close() {
      if (registry.live.delete(this.#id)) {
        send({ kind: "notification-closed", id: this.#id });
        this.#raise("close");
      }
    }

    #raise(type) {
      const event = new Event(type);
      this.dispatchEvent(event);
      const handler = this[`on${type}`];
      if (typeof handler === "function") {
        handler.call(this, event);
      }
    }
  }

  const installNotification = () => {
    if (globalThis.Notification !== DesktopNotification) {
      Object.defineProperty(globalThis, "Notification", hidden(DesktopNotification));
    }
  };
  installNotification();
  queueMicrotask(installNotification);
  setTimeout(installNotification, 0);
  document.addEventListener("readystatechange", installNotification);

  if (registry === globalThis.__wazzupRegistry) {
    const veilSelectors = [
      "#pane-side [role='row']",
      "#pane-side [role='listitem']",
      "#main [role='row']",
      "#main [role='application'] img",
      "#main video",
    ];
    const veilCss = (pixels) =>
      pixels > 0
        ? `${veilSelectors.join(",")}{filter:blur(${pixels}px);transition:filter .15s ease}` +
          `${veilSelectors.map((selector) => `${selector}:hover`).join(",")}{filter:none}`
        : "";
    const applyVeil = (pixels) => {
      let style = document.getElementById("wazzup-veil");
      if (!style) {
        style = document.createElement("style");
        style.id = "wazzup-veil";
        (document.head ?? document.documentElement).append(style);
      }
      style.textContent = veilCss(Number(pixels) || 0);
    };
    Object.defineProperty(globalThis, "__wazzupVeil", hidden(applyVeil));

    // The engine cannot decode H.264 or AAC, which WhatsApp videos use. Such a video is handed to
    // Wazzup instead: it plays it in a window or outside, or sends it back converted to WebM.
    const nativeSource = Object.getOwnPropertyDescriptor(HTMLMediaElement.prototype, "src");
    const nativeSetAttribute = Element.prototype.setAttribute;
    const partSize = 512 * 1024;
    const conversions = new Map();
    const handled = new WeakMap();
    let videoMode = "convert";
    let videoLabels = { downloading: "Downloading the video…", converting: "Converting the video…" };

    // A bar over the page while a video is read or converted, which can take a while.
    const progressBars = new Map();
    const showProgress = (key, label, fraction) => {
      let bar = progressBars.get(key);
      if (!bar) {
        bar = document.createElement("div");
        bar.setAttribute("role", "status");
        bar.style.cssText =
          "position:fixed;left:50%;bottom:56px;transform:translateX(-50%);z-index:2147483647;" +
          "min-width:280px;padding:12px 16px;border-radius:12px;background:rgba(32,32,32,.92);" +
          "color:#fff;font:14px system-ui,sans-serif;box-shadow:0 4px 16px rgba(0,0,0,.35);pointer-events:none";
        const text = document.createElement("div");
        const track = document.createElement("div");
        track.style.cssText = "margin-top:8px;height:6px;border-radius:3px;background:rgba(255,255,255,.2);overflow:hidden";
        const fill = document.createElement("div");
        fill.style.cssText = "height:100%;width:0;border-radius:3px;background:#25d366;transition:width .2s";
        track.append(fill);
        bar.append(text, track);
        (document.body ?? document.documentElement).append(bar);
        bar = { root: bar, text, fill };
        progressBars.set(key, bar);
      }
      const percent = fraction === null || fraction === undefined ? null : Math.round(fraction * 100);
      bar.text.textContent = percent === null ? label : `${label} ${percent}%`;
      bar.fill.style.width = percent === null ? "100%" : `${percent}%`;
      bar.fill.style.opacity = percent === null ? "0.5" : "1";
    };
    const hideProgress = (key) => {
      progressBars.get(key)?.root.remove();
      progressBars.delete(key);
    };
    let videoSequence = 0;

    const toBase64 = (bytes) => {
      let text = "";
      for (let offset = 0; offset < bytes.length; offset += 0x8000) {
        text += String.fromCharCode.apply(null, bytes.subarray(offset, offset + 0x8000));
      }
      return btoa(text);
    };
    const fromBase64 = (text) => Uint8Array.from(atob(text), (character) => character.charCodeAt(0));
    // canPlayType answers "maybe" for MP4 even without its codecs, so ask about H.264 itself.
    const playable = (element, type) =>
      /^video\/(mp4|quicktime|3gpp)/i.test(type)
        ? element.canPlayType('video/mp4; codecs="avc1.42E01E, mp4a.40.2"') !== ""
        : element.canPlayType(type) !== "";

    const sendVideo = async (blob, convert) => {
      const id = ++videoSequence;
      const bytes = new Uint8Array(await blob.arrayBuffer());
      const count = Math.max(1, Math.ceil(bytes.length / partSize));
      for (let index = 0; index < count; index += 1) {
        const part = bytes.subarray(index * partSize, (index + 1) * partSize);
        send({ kind: "video-part", id, index, last: index + 1 === count, data: toBase64(part), convert });
      }
      return id;
    };

    // A /stream/ address answers with the part of the video downloaded so far, so ask for the rest
    // until the response says the video is complete.
    const readWhole = async (address, progress) => {
      const parts = [];
      let received = 0;
      let type = "";
      let idle = 0;
      for (let round = 0; round < 4000; round += 1) {
        const response = await fetch(address, round === 0 ? {} : { headers: { Range: `bytes=${received}-` } });
        if (response.status === 416 && received > 0) {
          return new Blob(parts, { type });
        }
        if (!response.ok) {
          throw new Error(`status ${response.status}`);
        }
        const blob = await response.blob();
        type = type || blob.type;
        const range = /bytes (\d+)-(\d+)\/(\d+|\*)/.exec(response.headers.get("Content-Range") ?? "");
        if (response.status !== 206 || !range) {
          return round === 0 ? blob : new Blob([...parts, blob], { type });
        }
        const total = range[3] === "*" ? Infinity : Number(range[3]);
        if (Number(range[1]) === received && blob.size > 0) {
          parts.push(blob);
          received += blob.size;
          idle = 0;
          progress(total === Infinity ? null : received / total);
        } else {
          idle += 1;
          if (total === Infinity && idle > 120) {
            return new Blob(parts, { type });
          }
          await new Promise((resume) => setTimeout(resume, 250));
        }
        if (received >= total) {
          return new Blob(parts, { type });
        }
      }
      throw new Error("the video never finished downloading");
    };

    // WhatsApp sets the same address more than once, sometimes on new elements: each video is read,
    // sent and converted once.
    const converted = new Map();
    const inFlight = new Map();
    const recentlySent = new Map();

    const takeOver = async (element, address) => {
      if (converted.has(address)) {
        nativeSource.set.call(element, converted.get(address));
        return;
      }
      if (inFlight.has(address)) {
        inFlight.get(address).elements.add(element);
        return;
      }
      if (videoMode !== "convert" && Date.now() - (recentlySent.get(address) ?? 0) < 5000) {
        return;
      }
      const pending = { elements: new Set([element]), address };
      inFlight.set(address, pending);
      let blob;
      // Looping, muted videos are GIFs shown in the chat: only conversion can help them, quietly.
      const animation = element.loop || element.muted || element.hasAttribute("loop");
      const showDownload = (fraction) => {
        if (!animation) {
          showProgress(address, videoLabels.downloading, fraction);
        }
      };
      try {
        blob = await readWhole(address, showDownload);
      } catch (error) {
        console.warn("wazzup: cannot read video", error);
        hideProgress(address);
        inFlight.delete(address);
        pending.elements.forEach((waiting) => nativeSource.set.call(waiting, address));
        return;
      }
      const type = blob.type || "video/mp4";
      if (playable(element, type) || (animation && videoMode !== "convert")) {
        hideProgress(address);
        inFlight.delete(address);
        pending.elements.forEach((waiting) => nativeSource.set.call(waiting, address));
        return;
      }
      if (videoMode !== "convert") {
        hideProgress(address);
        inFlight.delete(address);
        recentlySent.set(address, Date.now());
        await sendVideo(blob, false);
        return;
      }
      if (!animation) {
        showProgress(address, videoLabels.converting, 0);
      }
      const id = await sendVideo(blob, true);
      conversions.set(id, { ...pending, parts: [], animation });
    };

    const receivePart = (id, data, last) => {
      const conversion = conversions.get(id);
      if (!conversion) {
        return;
      }
      if (data === null) {
        hideProgress(conversion.address);
        conversions.delete(id);
        inFlight.delete(conversion.address);
        conversion.elements.forEach((waiting) => nativeSource.set.call(waiting, conversion.address));
        return;
      }
      conversion.parts.push(fromBase64(data));
      if (last) {
        hideProgress(conversion.address);
        conversions.delete(id);
        inFlight.delete(conversion.address);
        const result = URL.createObjectURL(new Blob(conversion.parts, { type: "video/webm" }));
        converted.set(conversion.address, result);
        conversion.elements.forEach((waiting) => nativeSource.set.call(waiting, result));
      }
    };

    // WhatsApp plays opened videos from /stream/ addresses its service worker answers, and some
    // previews from blobs.
    const isVideoSource = (value) => {
      if (value.startsWith("blob:")) {
        return true;
      }
      try {
        const address = new URL(value, globalThis.location.href);
        return address.origin === globalThis.location.origin && address.pathname.startsWith("/stream/");
      } catch (_) {
        return false;
      }
    };
    const intercepts = (element, value) =>
      videoMode !== "native" &&
      element instanceof HTMLVideoElement &&
      typeof value === "string" &&
      isVideoSource(value) &&
      handled.get(element) !== value;

    const divert = (element, value) => {
      handled.set(element, value);
      setTimeout(() => takeOver(element, value), 0);
    };

    Object.defineProperty(HTMLMediaElement.prototype, "src", {
      configurable: true,
      enumerable: nativeSource.enumerable,
      get() {
        return nativeSource.get.call(this);
      },
      set(value) {
        if (intercepts(this, value)) {
          divert(this, value);
          return;
        }
        nativeSource.set.call(this, value);
      },
    });
    Element.prototype.setAttribute = function setAttribute(name, value) {
      if (String(name).toLowerCase() === "src" && intercepts(this, String(value))) {
        divert(this, String(value));
        return;
      }
      return nativeSetAttribute.call(this, name, value);
    };
    Object.defineProperty(globalThis, "__wazzupVideoMode", hidden((mode, labels) => {
      videoMode = String(mode);
      videoLabels = { ...videoLabels, ...(labels ?? {}) };
    }));
    Object.defineProperty(globalThis, "__wazzupVideoProgress", hidden((id, fraction) => {
      const conversion = conversions.get(id);
      if (conversion && !conversion.animation) {
        showProgress(conversion.address, videoLabels.converting, fraction);
      }
    }));
    Object.defineProperty(globalThis, "__wazzupVideoPart", hidden(receivePart));

    const NativeSocket = globalThis.WebSocket;
    const watchedHost = /(^|\.)whatsapp\.(net|com)$/i;
    let openSockets = 0;
    const report = (online) => send({ kind: "connection", online });
    class WatchedSocket extends NativeSocket {
      constructor(address, protocols) {
        super(address, protocols);
        let host = "";
        try {
          host = new URL(String(address), globalThis.location.href).hostname;
        } catch (_) {
          host = "";
        }
        if (!watchedHost.test(host)) {
          return;
        }
        let counted = false;
        this.addEventListener("open", () => {
          counted = true;
          openSockets += 1;
          if (openSockets === 1) {
            report(true);
          }
        });
        this.addEventListener("close", () => {
          if (!counted) {
            return;
          }
          counted = false;
          openSockets = Math.max(0, openSockets - 1);
          if (openSockets === 0) {
            report(false);
          }
        });
      }
    }
    Object.defineProperty(WatchedSocket, "name", { value: "WebSocket" });
    Object.defineProperty(globalThis, "WebSocket", hidden(WatchedSocket));
  }

  const alwaysPersistent = (target) => {
    if (target) {
      target.persist = () => Promise.resolve(true);
      target.persisted = () => Promise.resolve(true);
    }
    return target;
  };
  alwaysPersistent(navigator.storage);

  const buckets = navigator.storageBuckets;
  if (buckets?.open) {
    const open = buckets.open.bind(buckets);
    buckets.open = (name, options = {}) =>
      open(name, { ...options, persisted: false }).then(alwaysPersistent);
  }

  const permissions = navigator.permissions;
  if (permissions?.query) {
    const query = permissions.query.bind(permissions);
    const grantedStatus = (name) =>
      Object.assign(new EventTarget(), { name, state: "granted", onchange: null });
    const alwaysGranted = new Set(["notifications", "persistent-storage", "microphone", "camera"]);
    permissions.query = (descriptor) =>
      alwaysGranted.has(descriptor?.name)
        ? Promise.resolve(grantedStatus(descriptor.name))
        : query(descriptor);
  }
})();
