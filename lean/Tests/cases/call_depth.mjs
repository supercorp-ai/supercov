// Deep recursion: 5,000 nested calls run; 20,000 overflow Node's stack (and the model's limit) with
// a RangeError the program can catch, after which calls run again.
function down(k) {
  return k === 0 ? 0 : 1 + down(k - 1)
}
function nest(k) {
  return k === 0 ? [] : [nest(k - 1)]
}
export function main(log) {
  log.push(down(5000))
  try {
    down(20000)
    log.push('no overflow')
  } catch (e) {
    log.push([e instanceof RangeError, e.name, e.message, String(e)])
  }
  try {
    nest(30000)
  } catch (e) {
    log.push(e.message)
  }
  log.push(down(10))
}
