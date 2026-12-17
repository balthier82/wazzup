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

    const takeOver = async (element, address) => {
      let blob;
      try {
        blob = await (await fetch(address)).blob();
      } catch (error) {
        console.warn("wazzup: cannot read video", error);
        nativeSource.set.call(element, address);
        return;
      }
      const type = blob.type || "video/mp4";
      // Looping, muted videos are GIFs shown in the chat: only conversion can help them.
      const animation = element.loop || element.muted || element.hasAttribute("loop");
      if (playable(element, type) || (animation && videoMode !== "convert")) {
        nativeSource.set.call(element, address);
        return;
      }
      if (videoMode !== "convert") {
        await sendVideo(blob, false);
        return;
      }
      const id = await sendVideo(blob, true);
      conversions.set(id, { element, address, parts: [] });
    };

    const receivePart = (id, data, last) => {
      const conversion = conversions.get(id);
      if (!conversion) {
        return;
      }
      if (data === null) {
        conversions.delete(id);
        nativeSource.set.call(conversion.element, conversion.address);
        return;
      }
      conversion.parts.push(fromBase64(data));
      if (last) {
        conversions.delete(id);
        const converted = URL.createObjectURL(new Blob(conversion.parts, { type: "video/webm" }));
        nativeSource.set.call(conversion.element, converted);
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
    Object.defineProperty(globalThis, "__wazzupVideoMode", hidden((mode) => {
      videoMode = String(mode);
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
