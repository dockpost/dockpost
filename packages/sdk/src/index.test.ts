import { expect, it } from "vitest";

import { client } from "./index";

/** A client whose calls the test answers. */
function answered(answer: (method: string, params: any) => unknown) {
  const { port1, port2 } = new MessageChannel();
  const calls: [string, any][] = [];
  port2.onmessage = ({ data: { id, method, params } }) => {
    calls.push([method, params]);
    port2.postMessage({ kind: "result", id, result: answer(method, params) });
  };
  return { sdk: client(port1), calls };
}

it("hands dropped files over one by one, as base64", async () => {
  let id = 0;
  const { sdk, calls } = answered(() => [{ id: ++id }]);
  // Vitest runs in Node, which has File but no FileReader.
  (globalThis as any).FileReader = class {
    result = "";
    onload = () => {};
    async readAsDataURL(file: File) {
      this.result = `data:;base64,${btoa(await file.text())}`;
      this.onload();
    }
  };
  const from = [new File(["Hello"], "a.txt"), new File([], "empty")];

  const files = await sdk.mail.attach({ account: "a", draft: "d", from });

  expect(files).toEqual([{ id: 2 }]);
  expect(calls.map(([, params]) => params.from)).toEqual([
    { name: "a.txt", content: "SGVsbG8=" },
    { name: "empty", content: "" },
  ]);
  const large = { name: "large", size: 50_000_001 } as File;
  await expect(sdk.mail.attach({ account: "a", draft: "d", from: [large] })).rejects.toMatchObject({ code: "files-too-large" });
  expect(calls).toHaveLength(2);
});

it("resolves to a message only if unsubscribing takes one", async () => {
  const message = { to: [{ email: "leave@example.com" }], subject: "leave", text: "" };
  const { sdk } = answered((_, params) => (params.email === "address" ? { message } : {}));

  expect(await sdk.mail.unsubscribe({ account: "a", email: "address" })).toEqual(message);
  expect(await sdk.mail.unsubscribe({ account: "a", email: "list" })).toBeNull();
});
