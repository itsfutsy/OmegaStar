/** The same policy as validate_proxy_url in office/settings.rs. Only applies to changes. */
export function proxyAddressError(address: string): string | undefined {
  if (!address) return;
  const invalid = "Use a proxy URL with a host and no credentials, query string or fragment.";
  if (!/^https?:\/\//.test(address) || /[\\\s?#]/.test(address)) return invalid;
  let url: URL;
  try { url = new URL(address); } catch { return invalid; }
  if (!url.hostname || url.username || url.password) return invalid;
  const local = url.hostname === "localhost" || url.hostname === "[::1]" || /^127\.\d+\.\d+\.\d+$/.test(url.hostname);
  if (url.protocol === "http:" && !local) return "Use HTTPS for a remote proxy. HTTP is only allowed on this computer.";
}
