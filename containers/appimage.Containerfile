# Builds the AppImage of `millrace`. An AppImage runs only where glibc is at least as new as here, and the window
# needs GTK 4.12. AlmaLinux 9 has both that GTK and glibc 2.34. Debian 12 has GTK 4.8, and Ubuntu 24.04, which
# is what upstream's CI runs on, has glibc 2.39.
FROM docker.io/library/almalinux:9
# The image leaves out translations, which GTK needs for its own dialogs.
RUN rm -f /etc/rpm/macros.image-language-conf \
    && dnf install -y --enablerepo=crb --setopt=install_weak_deps=False \
      gcc-toolset-14-gcc-c++ cmake ninja-build pkgconf-pkg-config perl-interpreter \
      bzip2 openssl-devel zlib-devel gtk4-devel meson \
      adwaita-icon-theme dconf librsvg2 shared-mime-info squashfs-tools \
    && dnf clean all
ENV RUSTUP_HOME=/opt/rustup CARGO_HOME=/opt/cargo PATH=/opt/cargo/bin:/opt/rh/gcc-toolset-14/root/usr/bin:$PATH
RUN curl -fsSL https://sh.rustup.rs | sh -s -- -y --profile minimal --default-toolchain 1.100.1
ENV RUSTUP_TOOLCHAIN=1.100.1

# The only library that is too old for the window, which needs 1.50. It takes the place of the one that is there.
ARG PANGO=1.50.14
ARG PANGO_SHA256=1d67f205bfc318c27a29cfdfb6828568df566795df0cb51d2189cde7f2d581e8
ARG JOBS=4
RUN curl -fsSLo /pango.tar.xz https://download.gnome.org/sources/pango/1.50/pango-$PANGO.tar.xz \
    && echo "$PANGO_SHA256  /pango.tar.xz" | sha256sum -c \
    && mkdir /pango && tar -xf /pango.tar.xz -C /pango --strip-components 1 \
    && meson setup /pango-build /pango --prefix /usr --libdir lib64 --buildtype release --wrap-mode nodownload \
      -Dintrospection=disabled -Dgtk_doc=false \
    && ninja -C /pango-build -j $JOBS install && ldconfig && rm -r /pango /pango-build /pango.tar.xz

# The Boost of AlmaLinux does not compile as C++20. This is the version of the development image. libtorrent needs
# only the headers.
ARG BOOST=1.83.0
ARG BOOST_SHA256=6478edfe2f3305127cffe8caf73ea0176c53769f4bf1585be237eb30798c3b8e
RUN curl -fsSLo /boost.tar.bz2 \
      https://archives.boost.io/release/$BOOST/source/boost_$(echo $BOOST | tr . _).tar.bz2 \
    && echo "$BOOST_SHA256  /boost.tar.bz2" | sha256sum -c \
    && mkdir /boost && tar -xf /boost.tar.bz2 -C /boost --strip-components 1 --wildcards '*/boost' \
    && mv /boost/boost /usr/include/ && rm -r /boost /boost.tar.bz2

# Static, so that only libraries of the distribution have to be collected.
ARG LIBTORRENT=2.0.16
ARG LIBTORRENT_SHA256=8463b8d786141c3923dbf54ab34e5c3312af9913b591239cb0e30f66ead34b9b
RUN curl -fsSLo /lt.tar.gz \
      https://github.com/arvidn/libtorrent/releases/download/v$LIBTORRENT/libtorrent-rasterbar-$LIBTORRENT.tar.gz \
    && echo "$LIBTORRENT_SHA256  /lt.tar.gz" | sha256sum -c \
    && mkdir /lt && tar -xf /lt.tar.gz -C /lt --strip-components 1 \
    && cmake -S /lt -B /lt-build -G Ninja -DCMAKE_BUILD_TYPE=Release -DBUILD_SHARED_LIBS=OFF \
      -DCMAKE_POSITION_INDEPENDENT_CODE=ON \
      -DCMAKE_CXX_STANDARD=20 -DCMAKE_INSTALL_PREFIX=/opt/libtorrent -DCMAKE_INSTALL_LIBDIR=lib \
    && cmake --build /lt-build --parallel $JOBS && cmake --install /lt-build && rm -r /lt /lt-build /lt.tar.gz
ENV PKG_CONFIG_PATH=/opt/libtorrent/lib/pkgconfig

# The start of the AppImage, which mounts the rest. It is static and has its own FUSE library.
ARG RUNTIME=20251108
RUN case $(uname -m) in \
      aarch64) sum=00cbdfcf917cc6c0ff6d3347d59e0ca1f7f45a6df1a428a0d6d8a78664d87444 ;; \
      x86_64) sum=2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d ;; \
    esac \
    && curl -fsSLo /opt/runtime \
      https://github.com/AppImage/type2-runtime/releases/download/$RUNTIME/runtime-$(uname -m) \
    && echo "$sum  /opt/runtime" | sha256sum -c
WORKDIR /work
