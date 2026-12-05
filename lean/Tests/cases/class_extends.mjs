// extends, super(...), super.m(), static inheritance, field order, new.target prototypes.
export function main(log) {
  class Animal {
    sound = 'generic'
    legs
    constructor(name, legs) {
      this.name = name
      this.legs = legs
      log.push(['Animal ctor', name, this.describe()])
    }
    describe() { return this.name + ' says ' + this.sound }
    static create(name) { return new this(name, 4) }
    static kind() { return 'animal' }
  }
  class Dog extends Animal {
    sound = 'woof'
    tricks = []
    constructor(name) {
      log.push('Dog ctor before super')
      super(name, 4)
      log.push(['after super', this.sound, this.legs])
    }
    describe() { return super.describe() + '!' }
    learn(t) { this.tricks.push(t); return this }
    static kind() { return 'dog, a kind of ' + super.kind() }
  }
  class Puppy extends Dog {}
  const d = new Dog('rex').learn('sit').learn('roll')
  log.push(['dog', d.describe(), d.tricks, Object.keys(d)])
  const p = Puppy.create('bit')
  log.push(['puppy', p.describe(), p instanceof Puppy, p instanceof Dog, p instanceof Animal, Puppy.kind()])
  class Broken extends Animal { constructor() { log.push('no super') } }
  try { new Broken() } catch (e) { log.push(['missing super', e instanceof ReferenceError]) }
  class Returns { constructor() { return { replaced: true } } }
  log.push(['returned object', new Returns()])
}
