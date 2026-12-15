import { endpoint, HttpError, openAI, record, type Dependencies } from "./http.js";

// Validate the RIFF chunk layout before forwarding an upload.
export function validWav(body: Buffer): boolean {
  if (
    body.length < 44 || body.toString("ascii", 0, 4) !== "RIFF" ||
    body.toString("ascii", 8, 12) !== "WAVE" || body.readUInt32LE(4) !== body.length - 8
  ) return false;
  let format = false;
  let data = false;
  let offset = 12;
  while (offset + 8 <= body.length) {
    const kind = body.toString("ascii", offset, offset + 4);
    const size = body.readUInt32LE(offset + 4);
    const start = offset + 8;
    if (start + size > body.length) return false;
    if (kind === "fmt ") {
      if (size < 16) return false;
      const encoding = body.readUInt16LE(start);
      const channels = body.readUInt16LE(start + 2);
      const sampleRate = body.readUInt32LE(start + 4);
      const byteRate = body.readUInt32LE(start + 8);
      const blockAlign = body.readUInt16LE(start + 12);
      const bits = body.readUInt16LE(start + 14);
      if (
        ![1, 3].includes(encoding) || channels < 1 || channels > 2 ||
        sampleRate < 8_000 || sampleRate > 192_000 ||
        !(encoding === 3 ? [32, 64] : [8, 16, 24, 32]).includes(bits) ||
        blockAlign !== channels * bits / 8 || byteRate !== sampleRate * blockAlign
      ) return false;
      format = true;
    }
    if (kind === "data" && size > 0) data = true;
    offset = start + size + (size % 2);
  }
  return format && data && offset === body.length;
}

export function createTranscribeHandler(dependencies: Partial<Dependencies> = {}) {
  return endpoint(["audio/wav", "audio/x-wav", "audio/wave"], async (body, deps) => {
    if (!validWav(body)) throw new HttpError(400, "Invalid WAV audio");
    const form = new FormData();
    form.set("model", deps.env.OPENAI_TRANSCRIBE_MODEL || "whisper-1");
    form.set("response_format", "json");
    form.set("file", new Blob([new Uint8Array(body)], { type: "audio/wav" }), "audio.wav");
    const result = await openAI("audio/transcriptions", form, deps);
    if (!record(result) || typeof result.text !== "string" || result.text.length > 100_000) {
      throw new HttpError(502, "Invalid OpenAI transcription");
    }
    return { text: result.text };
  }, dependencies);
}
