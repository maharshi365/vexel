import { createHash, timingSafeEqual } from "node:crypto";
import type { IncomingMessage, ServerResponse } from "node:http";

export const MAX_BODY_BYTES = 4 * 1024 * 1024;

export class HttpError extends Error {
  constructor(public status: number, message: string) {
    super(message);
  }
}

export interface Dependencies {
  env: NodeJS.ProcessEnv;
  fetch: typeof fetch;
}

export type Handler = (req: IncomingMessage, res: ServerResponse) => Promise<void>;

type Stage = "read" | "parse" | "validate" | "serialize" | "upstream" | "output" | "total";

export class Timings {
  private values: string[] = [];

  end(stage: Stage, start: number): void {
    this.values.push(`${stage};dur=${(performance.now() - start).toFixed(2)}`);
  }

  measure<T>(stage: Stage, run: () => T): T {
    const start = performance.now();
    try {
      return run();
    } finally {
      this.end(stage, start);
    }
  }

  header(): string {
    return this.values.join(", ");
  }
}

export function endpoint(
  contentTypes: string[],
  run: (body: Buffer, dependencies: Dependencies, timings: Timings) => Promise<unknown>,
  overrides: Partial<Dependencies> = {},
): Handler {
  return async (req, res) => {
    const start = performance.now();
    const timings = new Timings();
    const finish = (result: unknown) => {
      const body = JSON.stringify(result);
      timings.end("total", start);
      // Fixed names and durations only: never include tokens, tasks, images or model output.
      res.setHeader("Server-Timing", timings.header());
      res.end(body);
    };
    res.setHeader("Cache-Control", "no-store");
    res.setHeader("Content-Type", "application/json; charset=utf-8");
    try {
      if (req.method !== "POST") {
        res.setHeader("Allow", "POST");
        throw new HttpError(405, "Method not allowed");
      }
      const dependencies = { env: process.env, fetch: globalThis.fetch, ...overrides };
      const token = dependencies.env.VEXEL_TOKEN;
      if (!token || !dependencies.env.OPENAI_API_KEY) {
        throw new HttpError(503, "Router is not configured");
      }
      const authorization = req.headers.authorization ?? "";
      const hash = (value: string) => createHash("sha256").update(value).digest();
      if (!timingSafeEqual(hash(authorization), hash(`Bearer ${token}`))) {
        throw new HttpError(401, "Unauthorized");
      }
      const contentType = req.headers["content-type"]?.split(";")[0]?.trim().toLowerCase();
      if (!contentType || !contentTypes.includes(contentType)) {
        throw new HttpError(415, "Unsupported content type");
      }
      const length = req.headers["content-length"];
      if (length !== undefined && (!/^\d+$/.test(length) || Number(length) > MAX_BODY_BYTES)) {
        throw new HttpError(413, "Request body is too large");
      }
      const chunks: Buffer[] = [];
      const readStart = performance.now();
      let size = 0;
      for await (const chunk of req) {
        const buffer = Buffer.isBuffer(chunk) ? chunk : Buffer.from(chunk);
        size += buffer.length;
        if (size > MAX_BODY_BYTES) throw new HttpError(413, "Request body is too large");
        chunks.push(buffer);
      }
      const body = chunks.length === 1 ? chunks[0]! : Buffer.concat(chunks, size);
      timings.end("read", readStart);
      const result = await run(body, dependencies, timings);
      res.statusCode = 200;
      finish(result);
    } catch (error) {
      res.statusCode = error instanceof HttpError ? error.status : 502;
      finish({
        error: error instanceof HttpError ? error.message : "Upstream request failed",
      });
    }
  };
}

export async function openAI(
  path: string,
  body: string | FormData,
  dependencies: Dependencies,
): Promise<unknown> {
  let response: Response;
  try {
    response = await dependencies.fetch(`https://api.openai.com/v1/${path}`, {
      method: "POST",
      headers: {
        Authorization: `Bearer ${dependencies.env.OPENAI_API_KEY}`,
        ...(typeof body === "string" ? { "Content-Type": "application/json" } : {}),
      },
      body,
      signal: AbortSignal.timeout(30_000),
    });
  } catch {
    throw new HttpError(502, "OpenAI request failed");
  }
  if (!response.ok) throw new HttpError(502, "OpenAI request failed");
  try {
    return await response.json();
  } catch {
    throw new HttpError(502, "Invalid OpenAI response");
  }
}

export function record(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}
