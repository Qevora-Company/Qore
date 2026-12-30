// Runs the Qore compiler away from the page, so a long program never blocks it.
let module, qore, calls = 0;
const text = new TextDecoder(), bytes = new TextEncoder();
let job;

async function load() {
  module ??= await WebAssembly.compile(await (await fetch("/qore.wasm")).arrayBuffer());
  // Each call leaves its reply in memory; starting over is cheaper than tidying up.
  if (qore && ++calls < 25) return;
  calls = 0;
  const output = (at, length) => postMessage({ job, chunk: new Uint8Array(qore.memory.buffer, at, length).slice() });
  qore = (await WebAssembly.instantiate(module, { page: { output } })).exports;
}

let queue = Promise.resolve();
onmessage = ({ data }) => { queue = queue.then(() => answer(data)); };

async function answer(data) {
  let result, took = 0;
  try {
    await load();
    job = data.job;
    const source = bytes.encode(data.source);
    const at = qore.room(source.length);
    new Uint8Array(qore.memory.buffer, at, source.length).set(source);
    const start = performance.now();
    const reply = qore.call(["check", "run", "test", "fix"].indexOf(data.what), at, source.length) >>> 0;
    took = performance.now() - start;
    const length = new DataView(qore.memory.buffer).getUint32(reply, true);
    result = JSON.parse(text.decode(new Uint8Array(qore.memory.buffer, reply + 4, length)));
  } catch (error) {
    qore = undefined;
    result = { errors: [], broken: module ? "The program used more memory than this page allows." : "The compiler could not be loaded. Check your connection and try again." };
    console.error(error);
  }
  postMessage({ job: data.job, result, took });
}
