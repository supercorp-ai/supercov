// Global isNaN and isFinite coerce their argument with ToNumber.
export function main(log) { log.push([isNaN(0/0), isNaN("12"), isNaN(undefined), isFinite("3"), isFinite(1/0), isFinite(null)]) }
