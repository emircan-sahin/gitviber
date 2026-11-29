import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";

// scripts/screen.js, what a device's tab runs in its pages, against a stand-in window with a Mac's
// screen: what the page finds of the device's, and that it goes back to the real one.
const source = readFileSync(new URL("../../src/scripts/screen.js", import.meta.url), "utf8");

interface Device {
  width: number;
  height: number;
  turned: boolean;
  touch: boolean;
}

function page() {
  class Screen {
    get width() {
      return 3440;
    }
    get height() {
      return 1440;
    }
    get availWidth() {
      return 3440;
    }
    get availHeight() {
      return 1415;
    }
  }
  class ScreenOrientation extends EventTarget {
    get type() {
      return "landscape-primary";
    }
    get angle() {
      return 0;
    }
  }
  const screen = new Screen() as Screen & { orientation: ScreenOrientation };
  screen.orientation = new ScreenOrientation();
  const window = Object.assign(new EventTarget(), { Screen, ScreenOrientation, screen }) as EventTarget & Record<string | symbol, unknown>;
  const run = (device: Device | null) => new Function("window", '"use strict";' + source.replace("__GV_SCREEN__", JSON.stringify(device)).replace("__GV_SCREEN_KEY__", '"k1"'))(window);
  return { window, screen, run };
}

const seen = (p: ReturnType<typeof page>) => ({
  w: p.screen.width,
  h: p.screen.height,
  aw: p.screen.availWidth,
  ah: p.screen.availHeight,
  type: p.screen.orientation.type,
  angle: p.screen.orientation.angle,
  orientation: p.window.orientation,
  has: "orientation" in p.window,
});

const iphone = { width: 393, height: 852, turned: false, touch: true };

test("a phone's page finds the phone's screen, upright or turned", () => {
  const p = page();
  p.run(iphone);
  assert.deepEqual(seen(p), { w: 393, h: 852, aw: 393, ah: 852, type: "portrait-primary", angle: 0, orientation: 0, has: true });
  const turns: string[] = [];
  p.window.addEventListener("orientationchange", () => turns.push("window"));
  p.screen.orientation.addEventListener("change", () => turns.push("screen"));
  // Turned in device mode: the page already loaded finds it, and hears it turn.
  p.run({ width: 852, height: 393, turned: true, touch: true });
  assert.deepEqual(seen(p), { w: 852, h: 393, aw: 852, ah: 393, type: "landscape-primary", angle: 90, orientation: 90, has: true });
  assert.deepEqual(turns, ["window", "screen"]);
});

test("a size has its screen but no window.orientation, which tells a phone", () => {
  const p = page();
  p.run({ width: 768, height: 1024, turned: false, touch: false });
  assert.deepEqual(seen(p), { w: 768, h: 1024, aw: 768, ah: 1024, type: "portrait-primary", angle: 0, orientation: undefined, has: false });
  p.run({ width: 1280, height: 800, turned: false, touch: false });
  assert.equal(p.screen.orientation.type, "landscape-primary");
  assert.equal(p.screen.orientation.angle, 0);
});

test("off, the page finds the real screen again; null in a page without it does nothing", () => {
  const p = page();
  p.run(iphone);
  p.run(null);
  assert.deepEqual(seen(p), { w: 3440, h: 1440, aw: 3440, ah: 1415, type: "landscape-primary", angle: 0, orientation: undefined, has: false });
  const fresh = page();
  fresh.run(null);
  assert.deepEqual(seen(fresh), seen(p));
  assert.deepEqual(Reflect.ownKeys(fresh.window), Reflect.ownKeys(page().window));
});

test("the page finds no handle to the updater, and can write window.orientation as on a phone", () => {
  const p = page();
  const before = Reflect.ownKeys(p.window);
  p.run(iphone);
  // Only window.orientation, a phone's own: nothing the page could call to change the screen.
  assert.deepEqual(new Set(Reflect.ownKeys(p.window)), new Set([...before, "orientation"]));
  assert.doesNotThrow(() => new Function("window", '"use strict"; window.orientation = 90;')(p.window));
  assert.equal(p.window.orientation, 0);
});
