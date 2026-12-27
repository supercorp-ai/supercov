# The same tests by a makefile that knows of nothing but `cc`.
CPPFLAGS += -Iinclude
CFLAGS ?= -O1
CXXFLAGS ?= -O1 -std=c++17

program: tests/program.o src/words.o src/number.o
	$(CXX) -o $@ $^

check: program
	./program positive
	./program negative
	./program inside
	./program total
	./program larger
	./program word

clean:
	rm -f program src/*.o tests/*.o

.PHONY: check clean
