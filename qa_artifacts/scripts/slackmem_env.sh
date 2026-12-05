#!/bin/bash
# SlackMem QA host environment.
export TOOLCHAIN_ROOT=/tmp/my-project/.toolchain
export PATH="$TOOLCHAIN_ROOT/gtk-sysroot/usr/bin:$TOOLCHAIN_ROOT/cargo/bin:$PATH"
export LD_LIBRARY_PATH="$TOOLCHAIN_ROOT/gtk-sysroot/usr/lib:$TOOLCHAIN_ROOT/gtk-sysroot/usr/lib/x86_64-linux-gnu:${LD_LIBRARY_PATH:-}"
export PKG_CONFIG_PATH="$TOOLCHAIN_ROOT/gtk-sysroot/usr/lib/x86_64-linux-gnu/pkgconfig:$TOOLCHAIN_ROOT/gtk-sysroot/usr/lib/pkgconfig:${PKG_CONFIG_PATH:-}"
export OPENSSL_DIR=/tmp/my-project/.toolchain/gtk-sysroot/usr
export OPENSSL_LIB_DIR=/tmp/my-project/.toolchain/gtk-sysroot/usr/lib/x86_64-linux-gnu
export OPENSSL_INCLUDE_DIR=/tmp/my-project/.toolchain/gtk-sysroot/usr/include
export OPENSSL_NO_VENDOR=1
export RUSTUP_HOME=/tmp/my-project/.toolchain/rustup
