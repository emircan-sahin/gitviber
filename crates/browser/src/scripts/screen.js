// A tab shown as a device (device mode: a phone, a tablet or a size): the page finds the device's
// screen as turned, not the Mac's: screen's sizes, screen.orientation, and a phone's or tablet's
// window.orientation. Runs in the page's world at document start, in every frame, in a device's
// tab only (macos/page_tools.rs). Run again with another device, or null, it changes what the
// main frame's page already loaded finds, as a phone turned doesn't load its page again; a
// frame's page gets it from its next load.
((asked, key) => {
  // The page holds no handle to the updater: it answers an event whose name only the app knows.
  const type = `gvscreen-${key}`;
  const call = { next: asked, taken: false };
  window.dispatchEvent(new CustomEvent(type, { detail: call }));
  if (call.taken || !asked) return;
  let now = asked;

  // Each read falls back to the real one once the tab is itself again.
  const over = (proto, name, value) => {
    const real = proto && Object.getOwnPropertyDescriptor(proto, name);
    if (!real?.get) return;
    Object.defineProperty(proto, name, {
      ...real,
      get() {
        return now ? value(now) : real.get.call(this);
      },
    });
  };
  const sizes = { width: (d) => d.width, height: (d) => d.height, availWidth: (d) => d.width, availHeight: (d) => d.height, availLeft: () => 0, availTop: () => 0 };
  for (const [name, value] of Object.entries(sizes)) over(window.Screen?.prototype, name, value);
  // A phone held upright, or turned a quarter to the left (its top to the left), as device mode turns it.
  over(window.ScreenOrientation?.prototype, "type", (d) => (d.width > d.height ? "landscape-primary" : "portrait-primary"));
  over(window.ScreenOrientation?.prototype, "angle", (d) => (d.turned ? 90 : 0));

  // Only a phone or tablet has window.orientation: pages tell a mobile one by it. A phone's
  // ignores a write, where a getter alone would throw on one in strict code.
  const orientation = () => {
    if (now?.touch) Object.defineProperty(window, "orientation", { get: () => (now?.turned ? 90 : 0), set() {}, configurable: true, enumerable: true });
    else delete window.orientation;
  };
  orientation();

  window.addEventListener(type, (e) => {
    const next = e.detail.next;
    e.detail.taken = true;
    const turned = !!now?.turned !== !!next?.turned;
    now = next;
    orientation();
    if (!turned) return;
    window.dispatchEvent(new Event("orientationchange"));
    window.screen?.orientation?.dispatchEvent?.(new Event("change"));
  });
})(__GV_SCREEN__, __GV_SCREEN_KEY__);
