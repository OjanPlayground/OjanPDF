// Self-check: `npx tsx src/editor/geometry.test.ts` (no test runner in this app).
import { pageMapper } from './geometry'

const eq = (a: number[], b: number[]) => a.every((v, i) => Math.abs(v - b[i]) < 1e-6)
for (const rotation of [0, 90, 180, 270]) {
  const size = rotation % 180 ? { width: 842, height: 595, rotation } : { width: 595, height: 842, rotation }
  const m = pageMapper(size, 1.5)
  for (const p of [[0, 0], [100, 700], [595, 842]] as [number, number][]) {
    const back = m.toPdf(...m.toView(...p))
    if (!eq(back, p)) throw new Error(`rotation ${rotation}: ${p} -> ${back}`)
    const [vx, vy] = m.toView(...p)
    if (vx < -1e-6 || vy < -1e-6 || vx > m.width + 1e-6 || vy > m.height + 1e-6) throw new Error(`rotation ${rotation}: ${p} off page`)
  }
}
// Unrotated: PDF bottom-left is the screen's bottom-left.
if (!eq(pageMapper({ width: 100, height: 200, rotation: 0 }, 1).toView(0, 0), [0, 200])) throw new Error('origin')
console.log('geometry ok')
