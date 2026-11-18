FROM archlinux:base-devel@sha256:fa2d4ce3310ddd90a4208e5168be8ad367da5129af1245f38fd2d803bcbe3239

# Use one signed repository snapshot for GCC, binutils, glibc, Rust and libraries.
RUN printf 'Server = https://archive.archlinux.org/repos/2026/11/18/$repo/os/$arch\n' \
        > /etc/pacman.d/mirrorlist \
    && pacman -Syyuu --noconfirm --needed gcc binutils glibc rust \
    && test "$(gcc -dumpfullversion)" = 16.2.1 \
    && test "$(getconf GNU_LIBC_VERSION)" = 'glibc 2.44' \
    && pacman -Scc --noconfirm
