import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { readFile } from "node:fs/promises";
import { createServer, type Server } from "node:http";
import { createPlanHandler } from "../src/plan.js";

// Only loopback HTTP is used. No real credentials or OpenAI requests.
const [fixture, count = "40"] = process.argv.slice(2);
const iterations = Number(count);
if (!fixture || !Number.isInteger(iterations) || iterations < 1) {
  throw new Error("Usage: npm run bench -- <jpeg-path> [positive iterations]; generate with python bench/fixture.py <jpeg-path>");
}
const jpeg = await readFile(fixture);
const image = jpeg.toString("base64");
const body = JSON.stringify({
  task: "Find the settings button",
  image,
  history: Array.from({ length: 50 }, (_, i) => `Action ${i}: inspected synthetic desktop`),
});
const listen = async (server: Server) => {
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  const address = server.address();
  assert.ok(address && typeof address !== "string");
  return `http://127.0.0.1:${address.port}`;
};
const close = (server: Server) =>
  new Promise<void>((resolve, reject) => server.close((error) => error ? reject(error) : resolve()));
const mock = createServer(async (req, res) => {
  assert.equal(req.url, "/v1/chat/completions");
  assert.equal(req.headers.authorization, "Bearer local-mock-key");
  let bytes = 0;
  // Drain the full body over real HTTP, without adding a second JSON parse to the profile.
  for await (const chunk of req) bytes += Buffer.byteLength(chunk);
  assert.ok(bytes > image.length);
  res.setHeader("Content-Type", "application/json");
  res.end(JSON.stringify({
    choices: [{ finish_reason: "stop", message: { content: '{"next_action":{"action":"done","text":"Finished"}}' } }],
  }));
});
const upstream = await listen(mock);
const handler = createPlanHandler({
  env: { VEXEL_TOKEN: "local-token", OPENAI_API_KEY: "local-mock-key" },
  fetch: (url, init) => {
    assert.equal(url, "https://api.openai.com/v1/chat/completions");
    return fetch(`${upstream}/v1/chat/completions`, init);
  },
});
const router = createServer((req, res) => { void handler(req, res); });
const samples: Record<string, number[]> = {};
const add = (name: string, value: number) => (samples[name] ??= []).push(value);
let peakHeap = 0;
let peakRss = 0;
try {
  const url = await listen(router);
  for (let i = -5; i < iterations; i++) {
    const start = performance.now();
    const response = await fetch(url, {
      method: "POST",
      headers: { Authorization: "Bearer local-token", "Content-Type": "application/json" },
      body,
    });
    assert.equal(response.status, 200, await response.clone().text());
    assert.deepEqual(await response.json(), { action: "done", text: "Finished" });
    if (i < 0) continue;
    add("roundtrip", performance.now() - start);
    for (const metric of response.headers.get("server-timing")?.split(",") ?? []) {
      const match = /^ *([a-z_]+);dur=([\d.]+)$/.exec(metric);
      if (match) add(match[1]!, Number(match[2]));
    }
    const memory = process.memoryUsage();
    peakHeap = Math.max(peakHeap, memory.heapUsed);
    peakRss = Math.max(peakRss, memory.rss);
  }
  const percentile = (values: number[], fraction: number) =>
    [...values].sort((a, b) => a - b)[Math.ceil(values.length * fraction) - 1]!.toFixed(2);
  console.log(JSON.stringify({
    node: process.version, jpegBytes: jpeg.length, jpegSha256: createHash("sha256").update(jpeg).digest("hex"),
    requestBytes: Buffer.byteLength(body), iterations,
    milliseconds: Object.fromEntries(Object.entries(samples).map(([name, values]) =>
      [name, { p50: percentile(values, 0.5), p95: percentile(values, 0.95) }])),
    sampledProcessPeakMiB: { heap: peakHeap / 2 ** 20, rss: peakRss / 2 ** 20 },
  }, null, 2));
} finally {
  await close(router);
  await close(mock);
}
