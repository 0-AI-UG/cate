const allocations = [];
const channel = new BroadcastChannel("cate-pdf-range-fixture");
const NativeUint8Array = globalThis.Uint8Array;

globalThis.Uint8Array = new Proxy(NativeUint8Array, {
  construct(target, args, constructor) {
    const bytes = Reflect.construct(target, args, constructor);
    if (args.length === 1 && typeof args[0] === "number" && bytes.byteLength > 8 * 1024 * 1024) {
      allocations.push(new WeakRef(bytes.buffer));
    }
    return bytes;
  },
});

channel.onmessage = () => {
  globalThis.gc();
  channel.postMessage(allocations.flatMap(ref => {
    const buffer = ref.deref();
    return buffer ? [buffer.byteLength] : [];
  }));
};

await import("/build/pdf.worker.mjs");
