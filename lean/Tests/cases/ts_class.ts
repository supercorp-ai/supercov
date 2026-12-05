// expect: [["rect:6",12,["kind","label","note","w","h","cache"]],[false,null,"rect"],["returned",null]]
// TypeScript class syntax: parameter properties, declare, definite and optional fields,
// overloads, abstract members, accessibility modifiers (compiled with target ES2022).
abstract class Shape {
  abstract area(): number
  declare tag: string
  label!: string
  note?: string
  constructor(protected readonly kind: string) {}
  describe(): string { return this.kind + ':' + this.area() }
}
class Rect extends Shape {
  private readonly cache = new Map<string, number>()
  constructor(public w: number, public h: number = 2) {
    super('rect')
  }
  area(): number
  area(scale: number): number
  area(scale = 1): number { return this.w * this.h * scale }
}
export function main(log: unknown[]) {
  const r = new Rect(3)
  log.push([r.describe(), r.area(2), Object.keys(r)])
  log.push(['tag' in r, r.label, (r as any).kind])
}
