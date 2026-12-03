#!/bin/sh
# Build the expression oracle against a libmapper source checkout.
# Usage: interop/expr/build.sh [path/to/libmapper]   (default: ../libmapper next to this repo)
# Needs a C compiler and liblo headers (any version; only the expression engine is compiled).
set -e
here="$(cd "$(dirname "$0")" && pwd)"
src="${1:-$here/../../../libmapper}"
src="$(cd "$src" && pwd)"
out="$here/build"
mkdir -p "$out"
cat > "$out/config.h" <<'H'
#define HAVE_GETTIMEOFDAY 1
#define PACKAGE_VERSION "oracle"
H
# value.c references the property table, which the oracle never uses.
printf 'void mpr_tbl_link_value(void){}\nvoid mpr_tbl_sort(void){}\n' > "$out/stubs.c"
lo_cflags="$(pkg-config --cflags liblo 2>/dev/null || echo -I/opt/homebrew/include)"
lo_libs="$(pkg-config --libs liblo 2>/dev/null || echo -L/opt/homebrew/lib -llo)"
cc -O1 -ffp-contract=off -w -DNDEBUG -I"$out" -I"$src/include" -I"$src/src" $lo_cflags \
   -o "$out/oracle" "$here/oracle.c" \
   "$src/src/expression.c" "$src/src/value.c" "$src/src/time.c" "$src/src/mpr_set_coerced.c" \
   "$out/stubs.c" $lo_libs -lm
echo "built $out/oracle (libmapper at $src, commit $(git -C "$src" rev-parse --short HEAD 2>/dev/null || echo unknown))"
