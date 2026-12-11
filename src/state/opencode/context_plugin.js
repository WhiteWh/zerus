// OpenCode V2 Promise plugin. Only the service launch overlay loads this file;
// nothing is installed into a person's OpenCode configuration or workspace.
import { execFile } from "node:child_process";
import { randomBytes, timingSafeEqual } from "node:crypto";
import { mkdtemp, rm } from "node:fs/promises";
import { createServer } from "node:net";

function advisorCommand(input) {
  switch (input.operation) {
    case "prepare": return ["prepare"];
    case "send":
      return typeof input.target === "string" && input.target !== ""
        ? ["send", input.target, "--json"]
        : undefined;
    case "begin": case "ack": case "finish": case "cancel": case "list":
      return ["wait", input.operation, "--json"];
    default: return undefined;
  }
}

async function advisorCall(ctx, call, input) {
  const command = advisorCommand(input);
  if (!command || call.automation || typeof input.request !== "undefined" && typeof input.request !== "string"
      || Buffer.byteLength(input.request ?? "") > 128 * 1024) {
    return { content: "Invalid Zerus Advisor tool operation." };
  }
  const folder = await mkdtemp("/tmp/zerus-oc-advisor-");
  const path = `${folder}/call`;
  const challenge = randomBytes(32).toString("hex");
  let helperPid;
  let used = false;
  const server = createServer((socket) => {
    let response = Buffer.alloc(0);
    socket.setTimeout(500, () => socket.destroy());
    socket.on("error", () => socket.destroy());
    socket.on("data", (chunk) => {
      const expected = Buffer.from(`${challenge}:${helperPid}\n`);
      if (used || response.length + chunk.length > expected.length) {
        socket.destroy();
        return;
      }
      response = Buffer.concat([response, chunk]);
      if (response.length !== expected.length) return;
      if (!timingSafeEqual(response, expected)) {
        socket.destroy();
        return;
      }
      used = true;
      socket.end("accepted\n");
    });
  });
  try {
    await new Promise((resolve, reject) => {
      server.once("error", reject);
      server.listen(path, resolve);
    });
    const args = ["--opencode-advisor", ctx.options.nonce, String(process.pid),
      ctx.location.directory, call.sessionID, call.messageID, path, ...command];
    return await new Promise((resolve) => {
      const child = execFile(ctx.options.hgs, args, {
        timeout: 30_000, maxBuffer: 256 * 1024, signal: call.signal,
        env: { PATH: process.env.PATH, HOME: process.env.HOME,
          XDG_CONFIG_HOME: process.env.XDG_CONFIG_HOME,
          XDG_STATE_HOME: process.env.XDG_STATE_HOME,
          HGS_CONFIG_DIR: process.env.HGS_CONFIG_DIR,
          OPENCODE_CONFIG_DIR: process.env.OPENCODE_CONFIG_DIR,
          HGS_STATE_DIR: ctx.options.state, HGS_OPENCODE_ADVISOR_CHALLENGE: challenge },
      }, (error, stdout, stderr) => {
        const content = error
          ? stderr?.trim().slice(0, 1000) || "Advisor status is unknown. Check the original operation before retrying."
          : stdout.trim();
        resolve({ content });
      });
      helperPid = child.pid;
      child.stdin?.on("error", () => {});
      child.stdin?.end(input.request ?? "");
    });
  } finally {
    if (server.listening) await new Promise((resolve) => server.close(resolve));
    await rm(folder, { recursive: true, force: true });
  }
}

export default {
  id: "zerus.agent-hint.context",
  setup: async (ctx) => {
    await ctx.session.hook("context", async (event) => {
      try {
        const output = await new Promise((resolve, reject) => {
          execFile(ctx.options.hgs, ["--opencode-agent-hint", ctx.options.nonce,
            String(process.pid), ctx.location.directory, event.sessionID], {
            timeout: 750, maxBuffer: 8192, windowsHide: true,
            env: { PATH: process.env.PATH, HOME: process.env.HOME,
              XDG_CONFIG_HOME: process.env.XDG_CONFIG_HOME,
              XDG_STATE_HOME: process.env.XDG_STATE_HOME,
              OPENCODE_CONFIG_DIR: process.env.OPENCODE_CONFIG_DIR,
              // Windows: the home folder and the system folder hgs needs there.
              USERPROFILE: process.env.USERPROFILE, APPDATA: process.env.APPDATA,
              LOCALAPPDATA: process.env.LOCALAPPDATA, SystemRoot: process.env.SystemRoot,
              HGS_STATE_DIR: ctx.options.state },
          }, (error, stdout) => error ? reject(error) : resolve(stdout));
        });
        const { context, advisor } = JSON.parse(output);
        // Preserve retained entry-backed instructions, including an unmarked
        // native entry; never append a second effective copy or edit messages.
        for (const [text, limit] of [[context, 256], [advisor, 2048]]) {
          if (typeof text !== "string" || text.length === 0 || text.length > limit) continue;
          if (!JSON.stringify([event.system, event.messages]).includes(text)) {
            event.system.push({ type: "text", text });
          }
        }
      } catch {
        // Optional context must never fail an agent turn or echo lookup errors.
      }
    });
    if (typeof ctx.tool?.transform === "function" && process.platform !== "win32") {
      await ctx.tool.transform((editor) => {
        editor.add({
          name: "zerus_advisor",
          description: "Run an Advisor operation for this OpenCode session. See hgs guide advisor for the request and reply protocol.",
          input: { type: "object", properties: {
            operation: { type: "string", enum: ["prepare", "begin", "ack", "finish", "cancel", "list", "send"] },
            request: { type: "string", description: "The JSON object the corresponding hgs command reads on stdin. Omit for prepare." },
            target: { type: "string", description: "The exact local Zerus session name for send." },
          }, required: ["operation"], additionalProperties: false },
          options: { codemode: false },
          execute: async (input, call) => {
            try {
              return await advisorCall(ctx, call, input);
            } catch {
              return { content: "Zerus could not verify this OpenCode Advisor call." };
            }
          },
        });
      });
    }
  },
};
