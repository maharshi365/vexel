import assert from "node:assert/strict";
import { randomFillSync } from "node:crypto";
import { createServer } from "node:http";
import { request } from "node:http";
import { test } from "node:test";
import { MAX_BODY_BYTES, type Dependencies, type Handler } from "../src/http.js";
import { actionSchema, createPlanHandler, validAction } from "../src/plan.js";
import { createTranscribeHandler, validWav } from "../src/transcribe.js";

const env = { VEXEL_TOKEN: "test-token", OPENAI_API_KEY: "test-key" };
const input = { task: "Open settings", image: "/9j/2Q==", history: [] };
const headers = { Authorization: "Bearer test-token", "Content-Type": "application/json" };
const completion = (action: unknown) => Response.json({
  choices: [{ finish_reason: "stop", message: { content: JSON.stringify({ next_action: action }) } }],
});

async function serve<T>(handler: Handler, run: (url: string) => Promise<T>): Promise<T> {
  const server = createServer((req, res) => { void handler(req, res); });
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  const address = server.address();
  assert.ok(address && typeof address !== "string");
  try {
    return await run(`http://127.0.0.1:${address.port}`);
  } finally {
    await new Promise<void>((resolve, reject) => server.close((error) => error ? reject(error) : resolve()));
  }
}

const plan = (overrides: Partial<Dependencies> = {}) => createPlanHandler({
  env,
  fetch: async () => completion({ action: "click", x: 0.25, y: 0.75 }),
  ...overrides,
});

function wav(): Buffer {
  const body = Buffer.alloc(46);
  body.write("RIFF");
  body.writeUInt32LE(38, 4);
  body.write("WAVEfmt ", 8);
  body.writeUInt32LE(16, 16);
  body.writeUInt16LE(1, 20);
  body.writeUInt16LE(1, 22);
  body.writeUInt32LE(16_000, 24);
  body.writeUInt32LE(32_000, 28);
  body.writeUInt16LE(2, 32);
  body.writeUInt16LE(16, 34);
  body.write("data", 36);
  body.writeUInt32LE(2, 40);
  return body;
}

function largeJpeg(): Buffer {
  const pixel = Buffer.from(
    "/9j/4AAQSkZJRgABAQEAYABgAAD/2wBDAAMCAgMCAgMDAwMEAwMEBQgFBQQEBQoHBwYIDAoMDAsKCwsNDhIQDQ4RDgsLEBYQERMUFRUVDA8XGBYUGBIUFRT/2wBDAQMEBAUEBQkFBQkUDQsNFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBT/wAARCAABAAEDASIAAhEBAxEB/8QAHwAAAQUBAQEBAQEAAAAAAAAAAAECAwQFBgcICQoL/8QAtRAAAgEDAwIEAwUFBAQAAAF9AQIDAAQRBRIhMUEGE1FhByJxFDKBkaEII0KxwRVS0fAkM2JyggkKFhcYGRolJicoKSo0NTY3ODk6Q0RFRkdISUpTVFVWV1hZWmNkZWZnaGlqc3R1dnd4eXqDhIWGh4iJipKTlJWWl5iZmqKjpKWmp6ipqrKztLW2t7i5usLDxMXGx8jJytLT1NXW19jZ2uHi4+Tl5ufo6erx8vP09fb3+Pn6/8QAHwEAAwEBAQEBAQEBAQAAAAAAAAECAwQFBgcICQoL/8QAtREAAgECBAQDBAcFBAQAAQJ3AAECAxEEBSExBhJBUQdhcRMiMoEIFEKRobHBCSMzUvAVYnLRChYkNOEl8RcYGRomJygpKjU2Nzg5OkNERUZHSElKU1RVVldYWVpjZGVmZ2hpanN0dXZ3eHl6goOEhYaHiImKkpOUlZaXmJmaoqOkpaanqKmqsrO0tba3uLm6wsPExcbHyMnK0tPU1dbX2Nna4uPk5ebn6Onq8vP09fb3+Pn6/9oADAMBAAIRAxEAPwD8qqKKKAP/2Q==",
    "base64",
  );
  const chunks = [pixel.subarray(0, 2)];
  let remaining = 2 * 1024 * 1024 - pixel.length;
  // Add legal JPEG comment segments so the fixture remains a decodable image.
  while (remaining > 0) {
    const payload = Math.min(remaining - 4, 65_533);
    const comment = randomFillSync(Buffer.alloc(payload + 4));
    comment.writeUInt16BE(0xfffe, 0);
    comment.writeUInt16BE(payload + 2, 2);
    chunks.push(comment);
    remaining -= comment.length;
  }
  chunks.push(pixel.subarray(2));
  return Buffer.concat(chunks);
}

test("plan sends vision and a strict schema, returning only one action", async () => {
  let calls = 0;
  await serve(plan({
    fetch: async (url, init) => {
      calls++;
      assert.equal(url, "https://api.openai.com/v1/chat/completions");
      assert.equal((init?.headers as Record<string, string>).Authorization, "Bearer test-key");
      const body = JSON.parse(init?.body as string);
      assert.equal(body.model, "gpt-4o-mini");
      assert.equal(body.response_format.json_schema.strict, true);
      assert.equal(body.response_format.json_schema.schema.additionalProperties, false);
      assert.equal(body.response_format.json_schema.schema.properties.next_action.anyOf.length, 5);
      assert.equal(body.messages[1].content[1].image_url.url, `data:image/jpeg;base64,${input.image}`);
      assert.deepEqual(JSON.parse(body.messages[1].content[0].text), { task: input.task, history: ["opened app"] });
      assert.ok(init?.signal);
      return completion({ action: "click", x: 0.25, y: 0.75 });
    },
  }), async (url) => {
    const response = await fetch(url, {
      method: "POST", headers, body: JSON.stringify({ ...input, history: ["opened app"] }),
    });
    assert.equal(response.status, 200);
    assert.equal(response.headers.get("cache-control"), "no-store");
    assert.deepEqual(await response.json(), { action: "click", x: 0.25, y: 0.75 });
  });
  assert.equal(calls, 1);
});

test("all action variants obey the tagged response contract", () => {
  for (const action of [
    { action: "click", x: 0, y: 1 },
    { action: "type", text: "hello" },
    { action: "scroll", lines: -3 },
    ...["enter", "tab", "escape", "backspace"].map((key) => ({ action: "press", key })),
    { action: "done", text: "Finished" },
  ]) assert.equal(validAction(action), true, JSON.stringify(action));
  for (const action of [
    { action: "click", x: -0.01, y: 0 },
    { action: "click", x: 0, y: 1.01 },
    { action: "click", x: NaN, y: 0 },
    { action: "click", x: 0, y: Infinity },
    { action: "scroll", lines: 1.5 },
    { action: "scroll", lines: Number.MAX_SAFE_INTEGER + 1 },
    { action: "press", key: "delete" },
    { action: "type", text: "x".repeat(10_001) },
    { action: "done", text: "ok", x: 1 },
    { action: "click", x: 0 },
    [{ action: "done", text: "ok" }],
    null,
  ]) assert.equal(validAction(action), false, JSON.stringify(action));
});

test("action bounds match the agent and count Unicode characters", () => {
  for (const action of [
    { action: "type", text: "a" },
    { action: "type", text: "😀".repeat(120) },
    { action: "done", text: "" },
    { action: "done", text: "😀".repeat(500) },
    ...[-10, -1, 1, 10].map((lines) => ({ action: "scroll", lines })),
  ]) assert.equal(validAction(action), true, JSON.stringify(action));
  for (const action of [
    { action: "type", text: "" },
    { action: "type", text: "a".repeat(121) },
    { action: "type", text: "😀".repeat(121) },
    { action: "done", text: "a".repeat(501) },
    { action: "done", text: "😀".repeat(501) },
    ...[-11, 0, 11].map((lines) => ({ action: "scroll", lines })),
    ...["\n", "\t", "\u0085", "\u00a0", "\u200b", "\u202e", "\ufe0f", "\u{e0100}"].flatMap(
      (text) => [{ action: "type", text }, { action: "done", text }],
    ),
  ]) assert.equal(validAction(action), false, JSON.stringify(action));
});

test("OpenAI action schema uses strict objects and supported bounded fields", () => {
  const variants = actionSchema.anyOf;
  const [click, type, scroll, press, done] = variants;
  for (const variant of variants) {
    assert.equal(variant.additionalProperties, false);
    assert.deepEqual(variant.required, Object.keys(variant.properties));
  }
  assert.deepEqual(click?.properties.action, { type: "string", enum: ["click"] });
  assert.deepEqual(type?.properties.text, { type: "string", minLength: 1, maxLength: 120 });
  assert.deepEqual(scroll?.properties.lines, {
    type: "integer", enum: [-10, -9, -8, -7, -6, -5, -4, -3, -2, -1, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10],
  });
  assert.deepEqual(press?.properties.key, { type: "string", enum: ["enter", "tab", "escape", "backspace"] });
  assert.deepEqual(done?.properties.text, { type: "string", maxLength: 500 });
});

test("plan accepts a 2 MiB screenshot and 50 history entries without regex stack overflow", async () => {
  const jpeg = largeJpeg();
  assert.equal(jpeg.length, 2 * 1024 * 1024);
  const image = jpeg.toString("base64");
  const history = Array.from({ length: 50 }, (_, index) => `Action ${index}`);
  let calls = 0;
  await serve(plan({
    fetch: async (_url, init) => {
      calls++;
      const body = JSON.parse(init?.body as string);
      assert.equal(body.messages[1].content[1].image_url.url, `data:image/jpeg;base64,${image}`);
      assert.deepEqual(JSON.parse(body.messages[1].content[0].text).history, history);
      return completion({ action: "done", text: "Finished" });
    },
  }), async (url) => {
    const response = await fetch(url, { method: "POST", headers, body: JSON.stringify({ ...input, image, history }) });
    assert.equal(response.status, 200);
    assert.deepEqual(await response.json(), { action: "done", text: "Finished" });
    for (const invalid of [`${image.slice(0, -1)}!`, `${image.slice(0, 100)}\n${image.slice(101)}`]) {
      const rejected = await fetch(url, {
        method: "POST", headers, body: JSON.stringify({ ...input, image: invalid }),
      });
      assert.equal(rejected.status, 400);
    }
  });
  assert.equal(calls, 1);
});

test("auth, method, configuration, and media type failures do not reach OpenAI", async () => {
  let calls = 0;
  const mock: typeof fetch = async () => { calls++; throw new Error("should not run"); };
  await serve(plan({ fetch: mock }), async (url) => {
    for (const authorization of ["", "test-token", "Bearer wrong"]) {
      const response = await fetch(url, {
        method: "POST", headers: { ...headers, Authorization: authorization }, body: JSON.stringify(input),
      });
      assert.equal(response.status, 401);
    }
    const method = await fetch(url);
    assert.equal(method.status, 405);
    assert.equal(method.headers.get("allow"), "POST");
    const media = await fetch(url, { method: "POST", headers: { Authorization: headers.Authorization }, body: "x" });
    assert.equal(media.status, 415);
  });
  for (const missing of [{ VEXEL_TOKEN: "test-token" }, { OPENAI_API_KEY: "test-key" }]) {
    await serve(plan({ env: missing, fetch: mock }), async (url) => {
      const response = await fetch(url, { method: "POST", headers, body: JSON.stringify(input) });
      assert.equal(response.status, 503);
    });
  }
  assert.equal(calls, 0);
});

test("plan rejects malformed, extra, oversized, and non-JPEG input before OpenAI", async () => {
  let calls = 0;
  await serve(plan({ fetch: async () => { calls++; throw new Error(); } }), async (url) => {
    const badBodies = [
      "{", "null", "[]",
      ...[
        { ...input, task: " " },
        { ...input, task: "x".repeat(4_001) },
        { ...input, history: Array(51).fill("x") },
        { ...input, history: ["x".repeat(2_001)] },
        { ...input, history: [1] },
        { ...input, extra: true },
        { ...input, image: "data:image/jpeg;base64,/9j/2Q==" },
        { ...input, image: "not base64" },
        { ...input, image: Buffer.from("not a JPEG").toString("base64") },
        { ...input, image: "" },
      ].map((body) => JSON.stringify(body)),
    ];
    for (const body of badBodies) {
      const response = await fetch(url, { method: "POST", headers, body });
      assert.equal(response.status, 400, body.slice(0, 100));
    }
    const response = await fetch(url, { method: "POST", headers, body: "x".repeat(MAX_BODY_BYTES + 1) });
    assert.equal(response.status, 413);
  });
  assert.equal(calls, 0);
});

test("plan requires canonical base64 padding and pad bits", async () => {
  let calls = 0;
  await serve(plan({ fetch: async () => { calls++; return completion({ action: "done", text: "" }); } }), async (url) => {
    // All three padding lengths, including marker-only JPEGs allowed by the existing contract.
    for (const bytes of [[255, 216, 255, 217], [255, 216, 0, 255, 217], [255, 216, 0, 0, 255, 217]]) {
      const image = Buffer.from(bytes).toString("base64");
      const response = await fetch(url, { method: "POST", headers, body: JSON.stringify({ ...input, image }) });
      assert.equal(response.status, 200, image);
    }
    for (const image of [
      "/9j/2R==", "/9jA/9l=", "/9j/2Q", "/9j/2Q===", "/9j/2Q=A",
      "/9j=2Q==", "/9j/2Q==AAAA", "/9j_2Q==", "/9j/2Q==\n", "/9j/", "====",
    ]) {
      const response = await fetch(url, { method: "POST", headers, body: JSON.stringify({ ...input, image }) });
      assert.equal(response.status, 400, image);
    }
  });
  assert.equal(calls, 3);
});

test("plan preserves escaped user data when inserting a validated image", async () => {
  const task = 'Inspect "url":null and \\ settings 😀';
  const history = ['"url":null', 'line one\nline two', 'data:image/jpeg;base64,'];
  let calls = 0;
  await serve(plan({
    fetch: async (_url, init) => {
      calls++;
      const body = JSON.parse(init?.body as string);
      assert.deepEqual(JSON.parse(body.messages[1].content[0].text), { task, history });
      assert.equal(body.messages[1].content[1].image_url.url, `data:image/jpeg;base64,${input.image}`);
      return completion({ action: "done", text: "Finished" });
    },
  }), async (url) => {
    const response = await fetch(url, { method: "POST", headers, body: JSON.stringify({ ...input, task, history }) });
    assert.equal(response.status, 200);
  });
  assert.equal(calls, 1);
});

test("plan timing metrics contain only fixed stage names and numeric durations", async () => {
  await serve(plan(), async (url) => {
    const response = await fetch(url, { method: "POST", headers, body: JSON.stringify(input) });
    assert.equal(response.status, 200);
    const timing = response.headers.get("server-timing") ?? "";
    const stages = timing.split(", ");
    assert.equal(stages.length, 7);
    for (const name of ["read", "parse", "validate", "serialize", "upstream", "output", "total"]) {
      assert.ok(stages.some((stage) => new RegExp(`^${name};dur=\\d+\\.\\d{2}$`).test(stage)), timing);
    }
    assert.doesNotMatch(timing, /test-token|test-key|settings|image|history/i);
    const denied = await fetch(url, { method: "POST", headers: { ...headers, Authorization: "wrong" }, body: JSON.stringify(input) });
    assert.equal(denied.status, 401);
    assert.match(denied.headers.get("server-timing") ?? "", /^total;dur=\d+\.\d{2}$/);
  });
});

test("chunked uploads cannot bypass the body limit", async () => {
  await serve(plan(), async (url) => {
    const status = await new Promise<number | undefined>((resolve, reject) => {
      const req = request(url, { method: "POST", headers }, (res) => {
        res.resume();
        res.on("end", () => resolve(res.statusCode));
      });
      req.on("error", reject);
      req.write(Buffer.alloc(MAX_BODY_BYTES));
      req.end(Buffer.alloc(1));
    });
    assert.equal(status, 413);
  });
});

test("invalid, refused, truncated, and failed model output becomes a safe 502", async () => {
  for (const mock of [
    async () => completion({ action: "click", x: 2, y: 0 }),
    async () => completion({ action: "type", text: "x".repeat(121) }),
    async () => completion({ action: "done", text: "x".repeat(501) }),
    async () => completion({ action: "scroll", lines: 0 }),
    async () => completion({ action: "scroll", lines: 11 }),
    async () => completion([{ action: "done", text: "x" }]),
    async () => Response.json({ choices: [{ finish_reason: "stop", message: { content: "{" } }] }),
    async () => Response.json({ choices: [{ finish_reason: "stop", message: { refusal: "no" } }] }),
    async () => Response.json({ choices: [{ finish_reason: "length", message: { content: "{}" } }] }),
    async () => new Response("secret upstream details", { status: 429 }),
    async () => new Response("not JSON"),
    async () => { throw new Error("secret API key"); },
  ]) {
    await serve(plan({ fetch: mock }), async (url) => {
      const response = await fetch(url, { method: "POST", headers, body: JSON.stringify(input) });
      assert.equal(response.status, 502);
      assert.doesNotMatch(await response.text(), /secret/);
    });
  }
});

test("transcribe forwards raw WAV as multipart and returns only text", async () => {
  let calls = 0;
  await serve(createTranscribeHandler({
    env,
    fetch: async (url, init) => {
      calls++;
      assert.equal(url, "https://api.openai.com/v1/audio/transcriptions");
      const form = init?.body;
      assert.ok(form instanceof FormData);
      assert.equal(form.get("model"), "whisper-1");
      assert.equal(form.get("response_format"), "json");
      const file = form.get("file");
      assert.ok(file instanceof Blob);
      assert.deepEqual(Buffer.from(await file.arrayBuffer()), wav());
      assert.equal((init?.headers as Record<string, string>)["Content-Type"], undefined);
      return Response.json({ text: "Open settings", ignored: "metadata" });
    },
  }), async (url) => {
    const response = await fetch(url, {
      method: "POST",
      headers: { ...headers, "Content-Type": "audio/wav" },
      body: new Uint8Array(wav()),
    });
    assert.equal(response.status, 200);
    assert.deepEqual(await response.json(), { text: "Open settings" });
  });
  assert.equal(calls, 1);
});

test("WAV validation rejects bad headers, chunk lengths, formats and empty audio", () => {
  assert.equal(validWav(wav()), true);
  const mutations = [
    (body: Buffer) => body.write("OggS"),
    (body: Buffer) => body.writeUInt32LE(999, 4),
    (body: Buffer) => body.writeUInt32LE(999, 16),
    (body: Buffer) => body.writeUInt16LE(9, 20),
    (body: Buffer) => body.writeUInt16LE(0, 22),
    (body: Buffer) => body.writeUInt32LE(0, 24),
    (body: Buffer) => body.writeUInt32LE(0, 28),
    (body: Buffer) => body.writeUInt16LE(0, 32),
    (body: Buffer) => body.writeUInt32LE(0, 40),
  ];
  for (const mutate of mutations) {
    const body = wav();
    mutate(body);
    assert.equal(validWav(body), false);
  }
  assert.equal(validWav(wav().subarray(0, 20)), false);
});

test("transcribe rejects invalid input without an upstream call", async () => {
  let calls = 0;
  await serve(createTranscribeHandler({
    env, fetch: async () => { calls++; throw new Error(); },
  }), async (url) => {
    const response = await fetch(url, {
      method: "POST", headers: { ...headers, "Content-Type": "audio/wav" }, body: "not WAV",
    });
    assert.equal(response.status, 400);
  });
  assert.equal(calls, 0);
});

test("transcribe rejects malformed upstream responses", async () => {
  await serve(createTranscribeHandler({
    env, fetch: async () => Response.json({ text: 7 }),
  }), async (url) => {
    const response = await fetch(url, {
      method: "POST", headers: { ...headers, "Content-Type": "audio/wav" },
      body: new Uint8Array(wav()),
    });
    assert.equal(response.status, 502);
  });
});
