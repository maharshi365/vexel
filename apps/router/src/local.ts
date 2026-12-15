import { createServer } from "node:http";
import plan from "../api/plan.js";
import transcribe from "../api/transcribe.js";

if (!process.env.VEXEL_TOKEN || !process.env.OPENAI_API_KEY) {
  throw new Error("Set VEXEL_TOKEN and OPENAI_API_KEY before starting the router.");
}

createServer((request, response) => {
  switch (request.url) {
    case "/api/plan": return plan(request, response);
    case "/api/transcribe": return transcribe(request, response);
    default: response.writeHead(404).end();
  }
}).listen(3000, "127.0.0.1", () => console.log("Vexel router: http://127.0.0.1:3000"));
