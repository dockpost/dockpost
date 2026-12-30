import { expect, test } from "vitest";

import { desktopSettings, patterns, setDesktopEnabled } from "./desktop";

test("notifies and runs on unless the user turned one off", () => {
  const values = new Map<string, string>();
  const storage = { getItem: (k: string) => values.get(k) ?? null, setItem: (k: string, v: string) => void values.set(k, v) };
  const choices = () => {
    const { notify, background } = desktopSettings(storage, (key) => key, "en-US");
    return { notify, background };
  };

  expect(choices()).toEqual({ notify: true, background: true });
  setDesktopEnabled(storage, "background", false);
  expect(choices()).toEqual({ notify: true, background: false });
  setDesktopEnabled(storage, "background", true);
  setDesktopEnabled(storage, "notifications", false);
  expect(choices()).toEqual({ notify: false, background: true });
});

test("tells the app how a language writes times and dates", () => {
  expect(patterns("de-DE")).toEqual({ time: "%H:%M", date: "%-d.%-m.%Y" });
  expect(patterns("en-GB")).toEqual({ time: "%H:%M", date: "%d/%m/%Y" });
  const { time, date } = patterns("en-US");
  expect(time).toMatch(/^%-I:%M\s%p$/);
  expect(date).toBe("%-m/%-d/%Y");
});
