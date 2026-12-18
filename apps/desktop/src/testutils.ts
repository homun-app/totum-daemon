// Il testo di un markup renderizzato sul server: senza i separatori che React
// mette fra nodi di testo adiacenti e con i caratteri decodificati.

export function plain(html: string): string {
  return html
    .replaceAll("<!-- -->", "")
    .replaceAll("<!--$-->", "")
    .replaceAll("&#x27;", "'")
    .replaceAll("&quot;", '"')
    .replaceAll("&amp;", "&")
    .replaceAll("&lt;", "<")
    .replaceAll("&gt;", ">");
}
