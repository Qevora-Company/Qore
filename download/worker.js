// Cloudflare keeps files of at most 25 MiB on its free plan, and the Windows
// setup is larger. `gather.py` cuts it into parts, and this sends them as one file.
// Everything else is a plain file and does not come here.
export default {
  async fetch(request, env, context) {
    const { origin, pathname } = new URL(request.url);
    const name = pathname.match(/^\/get\/([\w.-]+)$/)?.[1];
    const about = name && (await env.ASSETS.fetch(`${origin}/parts/${name}.json`));
    if (!about?.ok) return new Response("Not found", { status: 404 });
    if (request.method !== "GET" && request.method !== "HEAD") return new Response("Only GET", { status: 405 });
    const { size, parts, sha256 } = await about.json();
    const headers = {
      "Content-Type": "application/octet-stream",
      "Content-Length": String(size),
      "Content-Disposition": `attachment; filename="${name}"`,
      "Cache-Control": "no-cache",
      ETag: `"${sha256}"`,
      "X-Content-Type-Options": "nosniff",
    };
    if (request.method === "HEAD") return new Response(null, { headers });
    const { readable, writable } = new FixedLengthStream(size);
    context.waitUntil(send(env, origin, name, parts, writable));
    return new Response(readable, { headers });
  },
};

async function send(env, origin, name, parts, writable) {
  try {
    for (let i = 0; i < parts; i++) {
      const part = await env.ASSETS.fetch(`${origin}/parts/${name}.${i}`);
      if (!part.ok) throw new Error(`part ${i} is missing`);
      await part.body.pipeTo(writable, { preventClose: true });
    }
    await writable.close();
  } catch (error) {
    // The download fails instead of looking complete.
    await writable.abort(error).catch(() => {});
  }
}
