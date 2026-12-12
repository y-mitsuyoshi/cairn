/**
 * Shared RFC-3986 URI credential helpers and UI secret redaction utilities.
 * Ensures plaintext URI passwords are never displayed in headers, tooltips, or profile metadata.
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

/** Strip any embedded password from a URI authority while preserving scheme, user, host, and path. */
export function sanitizeUriPassword(uri: string): string {
  const trimmed = uri.trim();
  const schemeIdx = trimmed.indexOf("://");
  if (schemeIdx === -1) {
    return trimmed;
  }
  const scheme = trimmed.slice(0, schemeIdx);
  const rest = trimmed.slice(schemeIdx + 3);
  const slashIdx = rest.search(/[/?#]/);
  const authority = slashIdx === -1 ? rest : rest.slice(0, slashIdx);
  const suffix = slashIdx === -1 ? "" : rest.slice(slashIdx);
  const atIdx = authority.lastIndexOf("@");
  if (atIdx === -1) {
    return trimmed;
  }
  const userinfo = authority.slice(0, atIdx);
  const hostPort = authority.slice(atIdx + 1);
  const colonIdx = userinfo.indexOf(":");
  if (colonIdx === -1) {
    return trimmed;
  }
  const user = userinfo.slice(0, colonIdx);
  return user ? `${scheme}://${user}@${hostPort}${suffix}` : `${scheme}://${hostPort}${suffix}`;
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
  const slashIdx = rest.search(/[/?#]/);
  const authority = slashIdx === -1 ? rest : rest.slice(0, slashIdx);
  const suffix = slashIdx === -1 ? "" : rest.slice(slashIdx);
  const atIdx = authority.lastIndexOf("@");

  let existingUser = "";
  let hostPort = authority;
  if (atIdx !== -1) {
    const userinfo = authority.slice(0, atIdx);
    hostPort = authority.slice(atIdx + 1);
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
      return `${scheme}://${encodedUser}@${hostPort}${suffix}`;
    }
    return trimmedUri;
  }

  if (!encodedUser && !allowEmptyUser) {
    return trimmedUri;
  }

  const encodedPass = encodeRfc3986Userinfo(password);
  return `${scheme}://${encodedUser}:${encodedPass}@${hostPort}${suffix}`;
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
