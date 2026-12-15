// Run with `node apps/router/bench-plan.mjs` after `npm ci` in apps/router.
import { createServer } from "node:http";
import { spawn } from "node:child_process";
import { fileURLToPath } from "node:url";
import { tsImport } from "tsx/esm/api";

const { createPlanHandler } = await tsImport("./src/plan.ts", import.meta.url);
const token = "loopback-only";
const plan = createPlanHandler({
  env: { VEXEL_TOKEN: token, OPENAI_API_KEY: "unused" },
  fetch: async () => Response.json({
    choices: [{
      finish_reason: "stop",
      message: { content: JSON.stringify({ next_action: { action: "click", x: 0.5, y: 0.25 } }) },
    }],
  }),
});
const server = createServer((req, res) => {
  if (req.url === "/api/plan") return plan(req, res);
  res.writeHead(404).end();
});
server.listen(0, "127.0.0.1", () => {
  const test = spawn("cargo", ["test", "-q", "-p", "vexel", "--test", "local_plan", "--", "--ignored", "--nocapture"], {
    cwd: fileURLToPath(new URL("../..", import.meta.url)),
    stdio: "inherit",
    env: { ...process.env, VEXEL_TOKEN: token, VEXEL_URL: `http://127.0.0.1:${server.address().port}` },
  });
  test.on("exit", code => {
    process.exitCode = code ?? 1;
    server.close();
  });
});
