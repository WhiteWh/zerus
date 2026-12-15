/** Match the local ledger without persisting catalog labels. */
const encoder = new TextEncoder();
export async function reference(salt: string, domain: "session" | "profile", agent: string, id: string) {
  const seed = encoder.encode([salt, domain, agent, id].join("\0"));
  const bytes = await crypto.subtle.digest("SHA-256", seed);
  return Array.from(new Uint8Array(bytes), (n) => n.toString(16).padStart(2, "0")).join("");
}
