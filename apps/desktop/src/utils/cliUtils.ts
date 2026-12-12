/**
 * Shell / redis-cli style command tokenizer and command hints for KeyValueBrowser.
 */

export interface KvCommandHint {
  name: string;
  syntax: string;
  category: "read" | "write" | "dangerous";
}

export const REDIS_COMMAND_HINTS: ReadonlyArray<KvCommandHint> = [
  { name: "GET", syntax: "GET key", category: "read" },
  { name: "MGET", syntax: "MGET key [key ...]", category: "read" },
  { name: "SET", syntax: "SET key value [EX seconds]", category: "write" },
  { name: "DEL", syntax: "DEL key [key ...]", category: "write" },
  { name: "EXISTS", syntax: "EXISTS key [key ...]", category: "read" },
  { name: "TYPE", syntax: "TYPE key", category: "read" },
  { name: "TTL", syntax: "TTL key", category: "read" },
  { name: "PTTL", syntax: "PTTL key", category: "read" },
  { name: "EXPIRE", syntax: "EXPIRE key seconds", category: "write" },
  { name: "PERSIST", syntax: "PERSIST key", category: "write" },
  { name: "SCAN", syntax: "SCAN cursor [MATCH pattern] [COUNT count]", category: "read" },
  { name: "HGETALL", syntax: "HGETALL key", category: "read" },
  { name: "HGET", syntax: "HGET key field", category: "read" },
  { name: "HSET", syntax: "HSET key field value [field value ...]", category: "write" },
  { name: "HDEL", syntax: "HDEL key field [field ...]", category: "write" },
  { name: "LRANGE", syntax: "LRANGE key start stop", category: "read" },
  { name: "LPUSH", syntax: "LPUSH key element [element ...]", category: "write" },
  { name: "RPUSH", syntax: "RPUSH key element [element ...]", category: "write" },
  { name: "SMEMBERS", syntax: "SMEMBERS key", category: "read" },
  { name: "SADD", syntax: "SADD key member [member ...]", category: "write" },
  { name: "SREM", syntax: "SREM key member [member ...]", category: "write" },
  { name: "ZRANGE", syntax: "ZRANGE key start stop [WITHSCORES]", category: "read" },
  { name: "ZADD", syntax: "ZADD key score member [score member ...]", category: "write" },
  { name: "ZREM", syntax: "ZREM key member [member ...]", category: "write" },
  { name: "XRANGE", syntax: "XRANGE key start end [COUNT count]", category: "read" },
  { name: "PING", syntax: "PING [message]", category: "read" },
  { name: "INFO", syntax: "INFO [section]", category: "read" },
  { name: "DBSIZE", syntax: "DBSIZE", category: "read" },
  { name: "CLUSTER", syntax: "CLUSTER INFO | NODES | SLOTS", category: "read" },
  { name: "SENTINEL", syntax: "SENTINEL MASTERS | REPLICAS <name>", category: "read" },
  { name: "KEYS", syntax: "KEYS pattern (avoid in prod — use SCAN)", category: "dangerous" },
  { name: "FLUSHDB", syntax: "FLUSHDB [ASYNC] (destructive)", category: "dangerous" },
  { name: "FLUSHALL", syntax: "FLUSHALL [ASYNC] (destructive)", category: "dangerous" },
];

/**
 * Tokenize a Redis/Valkey CLI input line honoring single quotes, double quotes,
 * and backslash escapes inside double quotes (e.g. `SET msg "hello world"` -> `["SET", "msg", "hello world"]`).
 */
export function parseCliCommandArgs(input: string): string[] {
  const args: string[] = [];
  let current = "";
  let inSingle = false;
  let inDouble = false;
  let tokenStarted = false;

  for (let i = 0; i < input.length; i += 1) {
    const ch = input[i] ?? "";

    if (inSingle) {
      if (ch === "'") {
        inSingle = false;
      } else {
        current += ch;
      }
      continue;
    }

    if (inDouble) {
      if (ch === "\\" && i + 1 < input.length) {
        const next = input[i + 1] ?? "";
        i += 1;
        if (next === "n") {
          current += "\n";
        } else if (next === "r") {
          current += "\r";
        } else if (next === "t") {
          current += "\t";
        } else {
          current += next;
        }
      } else if (ch === '"') {
        inDouble = false;
      } else {
        current += ch;
      }
      continue;
    }

    if (/\s/.test(ch)) {
      if (tokenStarted) {
        args.push(current);
        current = "";
        tokenStarted = false;
      }
      continue;
    }

    if (ch === "'") {
      inSingle = true;
      tokenStarted = true;
      continue;
    }

    if (ch === '"') {
      inDouble = true;
      tokenStarted = true;
      continue;
    }

    if (ch === "\\" && i + 1 < input.length) {
      i += 1;
      current += input[i] ?? "";
      tokenStarted = true;
      continue;
    }

    current += ch;
    tokenStarted = true;
  }

  if (tokenStarted) {
    args.push(current);
  }

  return args;
}

export function matchKvCommandHints(input: string): KvCommandHint[] {
  const trimmed = input.trimStart();
  if (!trimmed) {
    return [];
  }
  const firstToken = (trimmed.split(/\s+/)[0] ?? "").toUpperCase();
  if (!firstToken) {
    return [];
  }
  return REDIS_COMMAND_HINTS.filter((h) => h.name.startsWith(firstToken)).slice(0, 6);
}
