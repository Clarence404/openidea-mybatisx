// 名单一次给全，内容在后台一小批一小批地读，点开哪个先读哪个。
// 读到哪里由这里记着，插件闲置后被回收、重启，接着要剩下的就行。
const ASK = 64;
const REDRAW_MS = 250;
const RETRY_MS = 1000;
const MAX_FAILURES = 3;
export const ISSUE_PAGE = 200;
// 后台自动读这么多个文件就停，用户点「继续读」再读这么多。点开的随时都读。
export const READ_PAGE = 5000;

const pause = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

export class MapperReader {
  // `idle`：面板看不见时宿主不保证消息送到，这时先停着。
  constructor(snapshot, { rpc, onProgress = () => {}, idle = () => false, limit = READ_PAGE }) {
    Object.assign(this, { snapshot, rpc, onProgress, idle, limit });
    this.entries = (snapshot.list || []).map(({ path, fqn, sure, xml }) => ({
      path,
      fqn,
      simpleName: fqn.slice(fqn.lastIndexOf(".") + 1),
      sure,
      xml,
      pending: true,
      methods: [],
      statements: [],
      issues: 0,
    }));
    this.byPath = new Map(this.entries.map((entry) => [entry.path, entry]));
    // 读不完时先读不确定的：它们读过才知道要不要列出来，别的名字已经在了。
    const order = this.total > limit ? [...this.entries].sort((a, b) => Boolean(a.sure) - Boolean(b.sure)) : this.entries;
    this.waiting = new Map(order.map((entry) => [entry.path, entry]));
    this.urgent = [];
    this.waiters = [];
    this.details = new Map();
    this.issuesOf = new Map();
    this.stopped = false;
    this.failed = "";
    this.lastDrawn = 0;
    this.publish();
  }

  get total() {
    return this.entries.length;
  }

  get read() {
    return this.total - this.waiting.size;
  }

  get complete() {
    return this.waiting.size === 0;
  }

  // 到了上限，等用户决定要不要继续。
  get paused() {
    return !this.complete && !this.failed && this.read >= this.limit;
  }

  get reading() {
    return !this.complete && !this.failed && !this.paused;
  }

  readMore() {
    this.limit = this.read + READ_PAGE;
    this.start();
    this.onProgress();
  }

  // 其他页面看的还是 `mappers` 和 `xmlMappers`，里面的内容随着读取变多。
  publish() {
    const { snapshot } = this;
    snapshot.mappers = this.entries.filter((entry) => !entry.gone && (entry.sure || !entry.pending));
    const xmls = new Map();
    for (const { xml, fqn, statements } of snapshot.mappers) {
      if (xml && !xmls.get(xml)?.statements.length) xmls.set(xml, { path: xml, namespace: fqn, statements });
    }
    snapshot.xmlMappers = [...xmls.values()];
    snapshot.detectedFrameworks = [...new Set(snapshot.mappers.map((entry) => entry.framework).filter(Boolean))].sort();
    snapshot.revision = (snapshot.revision || 0) + 1;
  }

  stop() {
    this.stopped = true;
    for (const waiter of this.waiters.splice(0)) waiter.done();
  }

  // 先读这些，都读到了（或读不了）就完成。
  first(paths) {
    const missing = new Set(paths.filter((path) => this.waiting.has(path)));
    if (!missing.size || this.stopped) return Promise.resolve();
    this.urgent = [...new Set([...missing, ...this.urgent])];
    return new Promise((done) => {
      this.waiters.push({ missing, done });
      this.start();
    });
  }

  async start() {
    if (this.running || this.stopped) return;
    this.running = true;
    this.failed = "";
    let failures = 0;
    while (!this.complete && !this.stopped && (this.urgent.length || this.read < this.limit)) {
      if (this.idle()) {
        await pause(RETRY_MS);
        continue;
      }
      try {
        await this.readBatch();
        failures = 0;
      } catch (error) {
        failures += 1;
        // 插件可能正在重启，等一下再试；一直不行就停下来说清楚，不能悄悄少一截。
        if (failures >= MAX_FAILURES) {
          this.failed = error instanceof Error ? error.message : String(error);
          break;
        }
        await pause(RETRY_MS);
      }
    }
    this.running = false;
    if (this.failed) for (const waiter of this.waiters.splice(0)) waiter.done();
    if (!this.stopped) this.draw(true);
  }

  async readBatch() {
    const paths = new Set(this.urgent.slice(0, ASK));
    const size = Math.min(ASK, this.limit - this.read);
    for (const path of this.waiting.keys()) {
      if (paths.size >= size) break;
      paths.add(path);
    }
    const asked = [...paths];
    const { items } = await this.rpc("readMappers", { paths: asked });
    if (this.stopped) return;
    if (!items?.length) throw new Error("no answer");
    const urgent = items.some((_, at) => this.urgent.includes(asked[at]));
    items.forEach((item, at) => this.accept(asked[at], item));
    this.urgent = this.urgent.filter((path) => this.waiting.has(path));
    this.draw(urgent);
    const done = this.waiters.filter(({ missing }) => [...missing].every((path) => !this.waiting.has(path)));
    this.waiters = this.waiters.filter((waiter) => !done.includes(waiter));
    for (const waiter of done) waiter.done();
  }

  accept(path, item) {
    this.waiting.delete(path);
    const entry = this.byPath.get(path);
    entry.pending = false;
    if (!item) {
      entry.gone = true;
      return;
    }
    Object.assign(entry, item, {
      simpleName: item.fqn.slice(item.fqn.lastIndexOf(".") + 1),
      methods: item.methods.map((name) => ({ name })),
      statements: item.statements.map(([id, kind]) => ({ id, kind })),
    });
  }

  // 每批都重画会让列表闪，也占时间：隔一会儿画一次，用户在等的那个马上画。
  draw(now) {
    if (!now && Date.now() - this.lastDrawn < REDRAW_MS) return;
    this.publish();
    this.lastDrawn = Date.now();
    this.onProgress();
  }

  // 一个 Mapper 的参数、类型和位置。没有时先返回 null，取到后再画一次；取不到时返回 `{ error }`。
  detail(path) {
    if (this.details.has(path)) return this.details.get(path);
    this.details.set(path, null);
    this.rpc("mapperDetail", { path })
      .catch((error) => ({ error }))
      .then((reply) => {
        this.details.set(path, reply);
        if (!this.stopped) this.onProgress();
      });
    return null;
  }

  // 这些 Mapper 的前 `limit` 条问题；`total` 是一共多少条。还没取到的先去取，取到后再画一次。
  issues(mappers, limit) {
    const found = [];
    const missing = [];
    let [total, covered] = [0, 0];
    for (const { path, issues } of mappers) {
      if (!issues) continue;
      total += issues;
      if (covered >= limit) continue;
      covered += issues;
      const known = this.issuesOf.get(path);
      if (known) found.push(...known);
      else missing.push(path);
    }
    if (missing.length) this.askIssues(missing);
    return { items: found.slice(0, limit), total, loading: missing.length > 0 && !this.issueError, error: this.issueError };
  }

  async askIssues(paths) {
    if (this.askingIssues || this.issueError || this.stopped) return;
    this.askingIssues = true;
    const asked = paths.slice(0, ASK);
    try {
      const { items } = await this.rpc("mapperIssues", { paths: asked });
      if (!items?.length) throw new Error("no answer");
      items.forEach((item, at) => this.issuesOf.set(asked[at], item));
    } catch (error) {
      this.issueError = error;
    }
    this.askingIssues = false;
    if (!this.stopped) this.onProgress();
  }

  retry() {
    this.issueError = null;
    for (const [path, reply] of this.details) if (reply?.error) this.details.delete(path);
    this.start();
    this.onProgress();
  }
}
