import type { PageSize, Rect } from '../composables/useBackendTransport'

export interface ViewRect { x: number; y: number; width: number; height: number }

/**
 * Maps between PDF user space (points, unrotated page, origin bottom-left) and the
 * on-screen page (pixels, as rendered with /Rotate applied, origin top-left).
 */
export function pageMapper(size: PageSize, scale: number) {
  const r = (((size.rotation ?? 0) % 360) + 360) % 360
  const sideways = r === 90 || r === 270
  const [W, H] = sideways ? [size.height, size.width] : [size.width, size.height]

  function toView(x: number, y: number): [number, number] {
    const [vx, vy] = r === 90 ? [y, x] : r === 180 ? [W - x, y] : r === 270 ? [H - y, W - x] : [x, H - y]
    return [vx * scale, vy * scale]
  }
  function toPdf(px: number, py: number): [number, number] {
    const [vx, vy] = [px / scale, py / scale]
    return r === 90 ? [vy, vx] : r === 180 ? [W - vx, vy] : r === 270 ? [W - vy, H - vx] : [vx, H - vy]
  }
  function rectToView(rect: Rect): ViewRect {
    const [ax, ay] = toView(rect.x, rect.y)
    const [bx, by] = toView(rect.x + rect.w, rect.y + rect.h)
    return { x: Math.min(ax, bx), y: Math.min(ay, by), width: Math.abs(bx - ax), height: Math.abs(by - ay) }
  }
  function rectToPdf(v: ViewRect): Rect {
    const [ax, ay] = toPdf(v.x, v.y)
    const [bx, by] = toPdf(v.x + v.width, v.y + v.height)
    return { x: Math.min(ax, bx), y: Math.min(ay, by), w: Math.abs(bx - ax), h: Math.abs(by - ay) }
  }
  return { toView, toPdf, rectToView, rectToPdf, width: size.width * scale, height: size.height * scale }
}

export const intersects = (a: Rect, b: Rect) => a.x < b.x + b.w && b.x < a.x + a.w && a.y < b.y + b.h && b.y < a.y + a.h

export const css = ([r, g, b]: [number, number, number], a = 1) => `rgba(${r},${g},${b},${a})`

export function hexToRgb(hex: string): [number, number, number] {
  const n = parseInt(hex.slice(1), 16)
  return [(n >> 16) & 255, (n >> 8) & 255, n & 255]
}
export const rgbToHex = (c: [number, number, number]) => `#${c.map((v) => v.toString(16).padStart(2, '0')).join('')}`

/** Renders a rubber-stamp style label to a PNG data URL. */
export function stampImage(text: string, color: [number, number, number]): string {
  const canvas = document.createElement('canvas')
  const ctx = canvas.getContext('2d')!
  const font = 'bold 64px Helvetica, Arial, sans-serif'
  ctx.font = font
  const w = Math.ceil(ctx.measureText(text).width) + 64
  canvas.width = w
  canvas.height = 112
  ctx.font = font
  ctx.strokeStyle = ctx.fillStyle = css(color)
  ctx.lineWidth = 8
  ctx.beginPath()
  ctx.roundRect(6, 6, w - 12, 100, 14)
  ctx.stroke()
  ctx.textBaseline = 'middle'
  ctx.fillText(text, 32, 58)
  return canvas.toDataURL('image/png')
}

export function readAsDataUrl(file: Blob): Promise<string> {
  return new Promise((resolve, reject) => {
    const r = new FileReader()
    r.onload = () => resolve(r.result as string)
    r.onerror = () => reject(r.error)
    r.readAsDataURL(file)
  })
}

/** Natural size of an image data URL. */
export function imageSize(src: string): Promise<{ width: number; height: number }> {
  return new Promise((resolve, reject) => {
    const img = new Image()
    img.onload = () => resolve({ width: img.naturalWidth, height: img.naturalHeight })
    img.onerror = reject
    img.src = src
  })
}
