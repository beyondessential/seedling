/** Has the browser save text as a file. */
export function saveAs(text: string[], type: string, name: string) {
  const url = URL.createObjectURL(new Blob(text, { type }));
  const a = document.createElement("a");
  a.href = url;
  a.download = name;
  document.body.appendChild(a);
  a.click();
  a.remove();
  URL.revokeObjectURL(url);
}
