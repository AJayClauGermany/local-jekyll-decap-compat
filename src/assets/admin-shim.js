// Lets Sveltia CMS work with the files of this site through the local preview
// server, using its "Work with Local Repository" mode. That mode expects the
// browser's folder picker, which only Chromium has; this stands in for it, so
// there is no folder to pick and Firefox and Safari work as well.
(() => {
  const { token, name: rootName } = window.jekyllLocal;
  const MARK = 'jekyllLocalKind';

  const fail = (message, name) => new DOMException(message, name);
  const url = (op, path, extra = '') => `/_local/fs/${op}?path=${encodeURIComponent(path)}${extra}`;

  async function call(op, path, { body, extra } = {}) {
    let response;
    try {
      response = await fetch(url(op, path, extra), { method: 'POST', headers: { 'X-Local-Token': token }, body });
    } catch {
      throw fail('The local preview is not running any more. Start it again, then reload this page.', 'NotReadableError');
    }
    if (response.ok) return response;
    const message = await response.text();
    if (response.status === 404) throw fail(message, 'NotFoundError');
    if (response.status === 409) throw fail(message, 'TypeMismatchError');
    if (response.status === 403) throw fail(message, 'NotAllowedError');
    throw fail(message, 'InvalidModificationError');
  }

  const checked = (name) => {
    if (typeof name !== 'string' || !name || name === '.' || name === '..' || /[/\\]/.test(name)) {
      throw new TypeError(`Name is not allowed: ${name}`);
    }
    return name;
  };
  const join = (dir, name) => (dir ? `${dir}/${checked(name)}` : checked(name));

  class LocalHandle {
    constructor(kind, name, path) {
      this[MARK] = kind;
      this.kind = kind;
      this.name = name;
      this.path = path;
    }
    async isSameEntry(other) {
      return !!other && other.kind === this.kind && other.path === this.path;
    }
    async queryPermission() {
      return 'granted';
    }
    async requestPermission() {
      return 'granted';
    }
    async remove({ recursive = false } = {}) {
      await call('remove', this.path, { extra: recursive ? '&recursive=1' : '' });
    }
  }

  class LocalFileHandle extends LocalHandle {
    async getFile() {
      const response = await call('read', this.path);
      const blob = await response.blob();
      const lastModified = Number(response.headers.get('X-Modified')) || Date.now();
      return new File([blob], this.name, { type: blob.type, lastModified });
    }
    async createWritable({ keepExistingData = false } = {}) {
      let data = keepExistingData ? new Blob([await this.getFile()]) : new Blob();
      let position = 0;
      const { path } = this;
      const put = (chunk, at) => {
        const blob = new Blob([chunk]);
        const gap = at > data.size ? [new Uint8Array(at - data.size)] : [];
        data = new Blob([data.slice(0, at), ...gap, blob, data.slice(at + blob.size)]);
        position = at + blob.size;
      };
      return {
        async write(chunk) {
          const command = chunk && typeof chunk === 'object' && 'type' in chunk && !(chunk instanceof Blob) ? chunk : null;
          if (!command) return put(chunk, position);
          if (command.type === 'seek') position = command.position;
          else if (command.type === 'truncate') await this.truncate(command.size);
          else put(command.data, command.position ?? position);
        },
        async seek(at) {
          position = at;
        },
        async truncate(size) {
          data = new Blob([data.slice(0, size), new Uint8Array(Math.max(0, size - data.size))]);
          position = Math.min(position, size);
        },
        async close() {
          await call('write', path, { body: data });
        },
        async abort() {},
      };
    }
    async move(target, newName) {
      const dir = typeof target === 'string' ? this.path.split('/').slice(0, -1).join('/') : target.path;
      const name = typeof target === 'string' ? target : (newName ?? this.name);
      const to = join(dir, name);
      await call('move', this.path, { extra: `&to=${encodeURIComponent(to)}` });
      this.name = name;
      this.path = to;
    }
  }

  class LocalDirectoryHandle extends LocalHandle {
    async *entries() {
      const list = await (await call('list', this.path)).json();
      for (const { name, kind } of list) yield [name, make(kind, name, join(this.path, name))];
    }
    async *keys() {
      for await (const [name] of this.entries()) yield name;
    }
    async *values() {
      for await (const [, handle] of this.entries()) yield handle;
    }
    [Symbol.asyncIterator]() {
      return this.entries();
    }
    async #get(kind, name, create) {
      const path = join(this.path, name);
      await call('get', path, { extra: `&kind=${kind}${create ? '&create=1' : ''}` });
      return make(kind, name, path);
    }
    getFileHandle(name, { create = false } = {}) {
      return this.#get('file', name, create);
    }
    getDirectoryHandle(name, { create = false } = {}) {
      return this.#get('directory', name, create);
    }
    async removeEntry(name, { recursive = false } = {}) {
      await call('remove', join(this.path, name), { extra: recursive ? '&recursive=1' : '' });
    }
    async resolve(other) {
      if (other.path === this.path) return [];
      const prefix = this.path ? `${this.path}/` : '';
      return other.path.startsWith(prefix) ? other.path.slice(prefix.length).split('/') : null;
    }
  }

  const make = (kind, name, path) =>
    kind === 'directory' ? new LocalDirectoryHandle(kind, name, path) : new LocalFileHandle(kind, name, path);

  const define = (name, value) => Object.defineProperty(window, name, { value, writable: true, configurable: true });
  define('showDirectoryPicker', async () => make('directory', rootName, ''));
  // The CMS looks these up to see what the browser can do.
  define('FileSystemHandle', LocalHandle);
  define('FileSystemFileHandle', LocalFileHandle);
  define('FileSystemDirectoryHandle', LocalDirectoryHandle);

  // The CMS remembers the folder in IndexedDB, which stores plain copies of
  // our handles. Turn them back into working ones when they are read.
  const result = Object.getOwnPropertyDescriptor(IDBRequest.prototype, 'result');
  const revive = (value) => (value && typeof value === 'object' && value[MARK] ? make(value.kind, value.name, value.path) : value);
  Object.defineProperty(IDBRequest.prototype, 'result', {
    ...result,
    get() {
      return revive(result.get.call(this));
    },
  });
})();
