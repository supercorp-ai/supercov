# make.sh <dir>: a package whose test says how it was started
set -e
mkdir -p $1/Sources/C $1/Sources/C/include $1/Sources/L $1/Tests/LT; cd $1
cat > Package.swift <<'P'
// swift-tools-version:5.9
import PackageDescription
let package = Package(name: "P", targets: [.target(name: "C"), .target(name: "L"), .testTarget(name: "LT", dependencies: ["L", "C"])])
P
echo 'public func f() -> Int { 1 }' > Sources/L/l.swift
echo 'int c(void);' > Sources/C/include/c.h
cat > Sources/C/c.c <<'P'
#define _GNU_SOURCE
#include <stdio.h>
#include <stdlib.h>
#include <unistd.h>
#include <sys/stat.h>
int c(void){return 1;}
extern char **environ;
__attribute__((constructor)) static void s(int n,char**a){char p[200];snprintf(p,200,"%s/%d.start",getenv("OUT"),getpid());FILE*f=fopen(p,"w");if(!f)return;struct stat x,y;fstat(1,&x);fstat(2,&y);char d[4096];fprintf(f,"ppid %d tty %d%d fifo %d%d same %d stdin-tty %d cwd %s\n",getppid(),isatty(1),isatty(2),S_ISFIFO(x.st_mode),S_ISFIFO(y.st_mode),x.st_ino==y.st_ino&&x.st_dev==y.st_dev,isatty(0),getcwd(d,4096));for(int i=0;i<n;i++)fprintf(f,"arg %s\n",a[i]);for(char**e=environ;*e;e++)fprintf(f,"env %s\n",*e);fclose(f);}
P
cat > Tests/LT/t.swift <<'P'
import XCTest
import Testing
import C
@testable import L
final class A: XCTestCase { func testA() { print("OUT-X"); fputs("ERR-X\n", stderr); XCTAssertEqual(Int(c()), f()) } }
@Test func b() { print("OUT-T"); fputs("ERR-T\n", stderr); #expect(f() == 1) }
P
