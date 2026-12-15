import { createTranscribeHandler } from "../src/transcribe.js";

export const config = { api: { bodyParser: false } };
export default createTranscribeHandler();
