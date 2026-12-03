class BoundedChunkLimitError extends RangeError {
  constructor(kind, limit) {
    super(`PDF ${kind} storage exceeds ${limit} bytes`);
    this.name = "BoundedChunkLimitError";
    this.kind = kind;
    this.limit = limit;
  }
}

class BoundedChunkedStream extends Stream {
  // Views retain the same chunk store. It never evicts data that a parser retry may need.
  #store;
  #isView;

  constructor(length, chunkSize, manager, limits, store = null) {
    super(0, 0, length, null);
    delete this.bytes;
    this.#isView = store !== null;
    if (!store) {
      const { residentBytes, materializationBytes } = limits;
      if (!Number.isSafeInteger(length) || length < 0 ||
          [chunkSize, residentBytes, materializationBytes].some(n => !Number.isSafeInteger(n) || n < 1)) {
        throw new RangeError("Invalid bounded PDF stream limits");
      }
      store = { length, residentBytes, materializationBytes, retained: 0, progressive: 0,
        chunks: new Map(), completeChunks: 0 };
    }
    this.#store = store;
    this.chunkSize = chunkSize;
    this.numChunks = Math.ceil(length / chunkSize);
    this.manager = manager;
  }

  get residentBytes() {
    return this.#store.retained;
  }

  get progressiveDataLength() {
    return this.#store.progressive;
  }

  get numChunksLoaded() {
    return this.#store.completeChunks;
  }

  get isDataLoaded() {
    return this.numChunksLoaded === this.numChunks || (this.#isView && this.getMissingChunks().length === 0);
  }

  hasChunk(index) {
    const chunk = this.#store.chunks.get(index);
    return chunk !== undefined && chunk.available === chunk.bytes.length;
  }

  getMissingChunks() {
    const begin = this.#isView ? Math.floor(this.start / this.chunkSize) : 0;
    const end = this.#isView ? Math.ceil(this.end / this.chunkSize) : this.numChunks;
    const missing = [];
    for (let index = begin; index < end; index++) {
      if (!this.hasChunk(index)) missing.push(index);
    }
    return missing;
  }

  nextEmptyChunk(begin) {
    for (let count = 0; count < this.numChunks; count++) {
      const index = (begin + count) % this.numChunks;
      if (!this.hasChunk(index)) return index;
    }
    return null;
  }

  *#parts(begin, end) {
    for (let position = begin; position < end;) {
      const index = Math.floor(position / this.chunkSize);
      const start = index * this.chunkSize;
      const length = Math.min(this.chunkSize, this.#store.length - start);
      const offset = position - start;
      const count = Math.min(length - offset, end - position);
      yield { index, length, offset, count, position };
      position += count;
    }
  }

  #receive(begin, bytes) {
    const { length, chunks } = this.#store;
    const end = begin + bytes.length;
    if (!Number.isSafeInteger(begin) || begin < 0 || end > length) {
      throw new RangeError("PDF data outside the source length");
    }
    let additional = 0;
    // Check the immutable snapshot and the full chunk capacity before copying any bytes.
    for (const { index, length, offset, count, position } of this.#parts(begin, end)) {
      const current = chunks.get(index);
      if (!current) {
        additional += length;
        if (this.residentBytes + additional > this.#store.residentBytes) {
          throw new BoundedChunkLimitError("resident", this.#store.residentBytes);
        }
      }
      const available = current?.available ?? 0;
      if (offset > available) throw new RangeError("PDF data leaves a gap inside a chunk");
      for (let byte = 0; byte < Math.min(count, available - offset); byte++) {
        if (current.bytes[offset + byte] !== bytes[position - begin + byte]) {
          throw new RangeError("PDF data conflicts with the captured bytes");
        }
      }
    }
    for (const { index, length, offset, count, position } of this.#parts(begin, end)) {
      let current = chunks.get(index);
      if (!current) {
        current = { bytes: new Uint8Array(length), available: 0 };
        chunks.set(index, current);
        this.#store.retained += length;
      }
      current.bytes.set(bytes.subarray(position - begin, position - begin + count), offset);
      if (current.available < length && offset + count === length) {
        this.#store.completeChunks++;
      }
      current.available = Math.max(current.available, offset + count);
    }
    return end;
  }

  onReceiveData(begin, data) {
    const bytes = this.#bytes(data);
    const end = begin + bytes.length;
    if (begin % this.chunkSize !== 0 || (end !== this.#store.length && end % this.chunkSize !== 0)) {
      throw new RangeError("Unaligned PDF range response");
    }
    this.#receive(begin, bytes);
  }

  onReceiveProgressiveData(data) {
    const bytes = this.#bytes(data);
    this.#store.progressive = this.#receive(this.progressiveDataLength, bytes);
  }

  #bytes(data) {
    if (data instanceof Uint8Array) return data;
    if (data instanceof ArrayBuffer) return new Uint8Array(data);
    throw new TypeError("PDF data must be bytes");
  }

  ensureByte(position) {
    if (!Number.isSafeInteger(position) || position < 0 || position >= this.#store.length) {
      throw new RangeError("PDF byte outside the source length");
    }
    const index = Math.floor(position / this.chunkSize);
    const chunk = this.#store.chunks.get(index);
    if (!chunk || position % this.chunkSize >= chunk.available) {
      throw new MissingDataException(position, position + 1);
    }
  }

  ensureRange(begin, end) {
    if (begin >= end) return;
    if (!Number.isSafeInteger(begin) || !Number.isSafeInteger(end) || begin < 0 || end > this.#store.length) {
      throw new RangeError("PDF range outside the source length");
    }
    for (const { index, offset, count } of this.#parts(begin, end)) {
      if ((this.#store.chunks.get(index)?.available ?? 0) < offset + count) {
        throw new MissingDataException(begin, end);
      }
    }
  }

  getByte() {
    const { pos } = this;
    if (pos >= this.end) return -1;
    this.ensureByte(pos);
    this.pos++;
    return this.#store.chunks.get(Math.floor(pos / this.chunkSize)).bytes[pos % this.chunkSize];
  }

  getBytes(length) {
    if (length !== undefined && (!Number.isSafeInteger(length) || length < 0)) {
      throw new RangeError("Invalid PDF read length");
    }
    const end = length ? this.pos + Math.min(length, this.end - this.pos) : this.end;
    const bytes = this.getByteRange(this.pos, end);
    this.pos = end;
    return bytes;
  }

  getByteRange(begin, end) {
    if (!Number.isSafeInteger(begin) || !Number.isSafeInteger(end)) {
      throw new RangeError("Invalid PDF byte range");
    }
    begin = Math.max(0, begin);
    end = Math.min(end, this.end);
    const length = Math.max(0, end - begin);
    if (length > this.#store.materializationBytes) {
      throw new BoundedChunkLimitError("materialization", this.#store.materializationBytes);
    }
    this.ensureRange(begin, end);
    const bytes = new Uint8Array(length);
    for (const { index, offset, count, position } of this.#parts(begin, end)) {
      bytes.set(this.#store.chunks.get(index).bytes.subarray(offset, offset + count), position - begin);
    }
    return bytes;
  }

  #view(start, end, dict) {
    const substream = new BoundedChunkedStream(this.#store.length, this.chunkSize, this.manager, null, this.#store);
    substream.start = substream.pos = start;
    substream.end = end;
    substream.dict = dict;
    return substream;
  }

  makeSubStream(start, length, dict = null) {
    const end = length ? start + length : this.end;
    if (![start, end].every(Number.isSafeInteger) || start < 0 || end < start || end > this.end) {
      throw new RangeError("Invalid PDF substream");
    }
    if (length) {
      this.ensureRange(start, end);
    } else if (start < end) {
      this.ensureByte(start);
    }
    return this.#view(start, end, dict);
  }

  clone() {
    return this.#view(this.start, this.end, this.dict?.clone());
  }

  getBaseStreams() {
    return [this];
  }
}
