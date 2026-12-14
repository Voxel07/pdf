import type { PDFDocumentLoadingTask, PDFDocumentProxy } from 'pdfjs-dist';

export type PdfDoc = PDFDocumentProxy;

// Import the renderer and its worker only when a PDF is actually opened.
async function openData(data: Uint8Array): Promise<PDFDocumentLoadingTask> {
  const [pdfjs, { default: workerUrl }] = await Promise.all([
    import('pdfjs-dist/legacy/build/pdf.mjs'),
    import('pdfjs-dist/legacy/build/pdf.worker.min.mjs?url'),
  ]);
  pdfjs.GlobalWorkerOptions.workerSrc = workerUrl;
  const resources = new URL(`${import.meta.env.BASE_URL}pdfjs/`, location.origin);
  return pdfjs.getDocument({
    data,
    cMapUrl: new URL('cmaps/', resources).href,
    cMapPacked: true,
    standardFontDataUrl: new URL('standard_fonts/', resources).href,
    wasmUrl: new URL('wasm/', resources).href,
  });
}

/** Destroy the returned task on replacement/unmount, including while it is loading. */
export async function openPdf(url: string, headers: Record<string, string> = {}, signal?: AbortSignal): Promise<PDFDocumentLoadingTask> {
  const res = await fetch(url, { headers, signal });
  if (!res.ok) throw new Error(`could not load PDF (${res.status})`);
  return openData(new Uint8Array(await res.arrayBuffer()));
}

/** Opens a PDF blob; destroy the returned task when done to release its worker. */
export async function openPdfBlob(blob: Blob): Promise<PDFDocumentLoadingTask> {
  return openData(new Uint8Array(await blob.arrayBuffer()));
}
