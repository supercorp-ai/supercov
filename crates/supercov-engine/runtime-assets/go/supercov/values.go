//go:build go1.18

package supercov

// CV is C for a decision used as a value -- `ok := a && b` -- where the
// operand's own boolean type has to survive the wrapper: `type Flag bool` is
// not assignable from `bool`, so converting would change what the
// expression is.
func CV[T ~bool](vector *Vector, index uint8, value T) T {
	C(vector, index, bool(value))
	return value
}

// TV, FV and BV are T, F and B for a condition of such a decision.
func TV[V ~bool](end uint32, value V) V {
	T(end, bool(value))
	return value
}

func FV[V ~bool](end uint32, value V) V {
	F(end, bool(value))
	return value
}

func BV[V ~bool](whenTrue, whenFalse uint32, value V) V {
	B(whenTrue, whenFalse, bool(value))
	return value
}

// BDV is BD for a decision used as a value, returning the expression with
// the type it had.
func BDV[T ~bool](whenTrue, whenFalse, id uint32, vector *Vector, value T) T {
	BD(whenTrue, whenFalse, id, vector, bool(value))
	return value
}
