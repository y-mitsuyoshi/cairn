/**
 * Shared RFC-3986 URI credential helpers and UI secret redaction utilities.
 * Ensures plaintext URI passwords are never displayed in headers, tooltips, or profile metadata.
 *
 * Security (H5): Scans for the rightmost `@` before whitespace/quote delimiters so unescaped
 * `/`, `?`, or `#` characters inside passwords never bypass stripping.
 */

export function encodeRfc3986Userinfo(raw: string): string {
  return encodeURIComponent(raw).replace(
    /[!'()*]/g,
    (c) => `%${c.charCodeAt(0).toString(16).toUpperCase()}`,
  );
}

export function normalizeUriUserinfo(rawUser: string): string {
  try {
    return encodeRfc3986Userinfo(decodeURIComponent(rawUser));
  } catch {
    return encodeRfc3986Userinfo(rawUser);
  }
}

/**
 * Locate the userinfo boundary `@` in `rest` (everything after `scheme://`).
 * Scans the rightmost `@` that precedes whitespace/quotes (or end of token) so passwords
 * containing unencoded `/`, `?`, or `#` still get properly classified as userinfo.
 */
function findUserinfoAtIndex(rest: string): number {
  const tokenEndMatch = /[\s"'<>]/.exec(rest);
  const tokenSlice = tokenEndMatch ? rest.slice(0, tokenEndMatch.index) : rest;
  const atIdx = tokenSlice.lastIndexOf("@");
  if (atIdx === -1) {
    return -1;
  }
  const afterAt = tokenSlice.slice(atIdx + 1);
  // After `@`, a valid authority must start with a host character (not empty or pure query/fragment).
  if (!afterAt || /^[/?#]/.test(afterAt)) {
    // Fallback to classic pre-slash authority check in case `@` only appeared in a query parameter
    const slashIdx = tokenSlice.search(/[/?#]/);
    const classicAuthority = slashIdx === -1 ? tokenSlice : tokenSlice.slice(0, slashIdx);
    return classicAuthority.lastIndexOf("@");
  }
  // If the text between the first path/query delimiter and `@` looks like an email in a query
  // (e.g. `https://host/path?email=a@b.com`), ensure there is a `:` before the first `/` OR
  // no `=` directly before the `@` segment in the query string.
  const firstDelimIdx = tokenSlice.search(/[/?#]/);
  if (firstDelimIdx !== -1 && firstDelimIdx < atIdx) {
    const beforeAt = tokenSlice.slice(0, atIdx);
    const hasColonBeforeDelim = beforeAt.slice(0, firstDelimIdx).includes(":");
    // Case 1: `scheme://user:p/a?s#s@host/db` -> colon appears before the first delimiter!
    if (hasColonBeforeDelim) {
      return atIdx;
    }
    // Case 2: `scheme://host/path?email=foo@bar.com` -> no user:pass before first delimiter.
    return -1;
  }
  return atIdx;
}

/** Strip any embedded password from a URI authority while preserving scheme, user, host, and path. */
export function sanitizeUriPassword(uri: string): string {
  const trimmed = uri.trim();
  const schemeIdx = trimmed.indexOf("://");
  if (schemeIdx === -1) {
    return trimmed;
  }
  const scheme = trimmed.slice(0, schemeIdx);
  const rest = trimmed.slice(schemeIdx + 3);
  const atIdx = findUserinfoAtIndex(rest);
  if (atIdx === -1) {
    return trimmed;
  }
  const userinfo = rest.slice(0, atIdx);
  const hostAndSuffix = rest.slice(atIdx + 1);
  const colonIdx = userinfo.indexOf(":");
  if (colonIdx === -1) {
    return trimmed;
  }
  const user = userinfo.slice(0, colonIdx);
  return user ? `${scheme}://${user}@${hostAndSuffix}` : `${scheme}://${hostAndSuffix}`;
}

export function splitNodeList(raw: string): string[] {
  return raw
    .split(/[,\n]/)
    .map((item) => item.trim())
    .filter((item) => item.length > 0);
}

/** Redact passwords from a comma- or newline-separated list of URIs (e.g. Redis Cluster / Sentinel). */
export function sanitizeUriList(raw: string): string {
  const nodes = splitNodeList(raw);
  if (nodes.length === 0) {
    return "";
  }
  return nodes.map(sanitizeUriPassword).join(", ");
}

export function injectUriCredentials(
  rawUri: string,
  username: string,
  password: string,
  allowEmptyUser: boolean,
): string {
  const trimmedUri = rawUri.trim();
  const schemeIdx = trimmedUri.indexOf("://");
  if (schemeIdx === -1) {
    return trimmedUri;
  }
  const scheme = trimmedUri.slice(0, schemeIdx);
  const rest = trimmedUri.slice(schemeIdx + 3);
  const atIdx = findUserinfoAtIndex(rest);

  let existingUser = "";
  let hostAndSuffix = rest;
  if (atIdx !== -1) {
    const userinfo = rest.slice(0, atIdx);
    hostAndSuffix = rest.slice(atIdx + 1);
    const colonIdx = userinfo.indexOf(":");
    if (colonIdx !== -1) {
      const existingPass = userinfo.slice(colonIdx + 1);
      if (existingPass.length > 0) {
        return trimmedUri;
      }
      existingUser = userinfo.slice(0, colonIdx);
    } else {
      existingUser = userinfo;
    }
  }

  const encodedUser = existingUser
    ? normalizeUriUserinfo(existingUser)
    : username.trim()
      ? encodeRfc3986Userinfo(username.trim())
      : "";

  if (!password) {
    if (encodedUser && atIdx === -1) {
      return `${scheme}://${encodedUser}@${hostAndSuffix}`;
    }
    return trimmedUri;
  }

  if (!encodedUser && !allowEmptyUser) {
    return trimmedUri;
  }

  const encodedPass = encodeRfc3986Userinfo(password);
  return `${scheme}://${encodedUser}:${encodedPass}@${hostAndSuffix}`;
}

export function applyRedisTlsScheme(url: string, tlsEnabled: boolean): string {
  if (!tlsEnabled) {
    return url;
  }
  if (url.startsWith("redis://")) {
    return `rediss://${url.slice("redis://".length)}`;
  }
  return url;
}
