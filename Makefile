PREFIX ?= /usr/local
SYSTEMD_DIR ?= /etc/systemd/system
MODULES_LOAD_DIR ?= /etc/modules-load.d

.PHONY: build install uninstall test clean

build:
	cargo build --release

test:
	cargo test

install: build
	sudo install -Dm755 target/release/kde-plasma-framework-keyboard-brightness $(PREFIX)/bin/kde-plasma-framework-keyboard-brightness
	sudo install -Dm644 kde-plasma-framework-keyboard-brightness.service $(SYSTEMD_DIR)/kde-plasma-framework-keyboard-brightness.service
	sudo install -Dm644 kde-plasma-framework-keyboard-brightness.modules-load.conf $(MODULES_LOAD_DIR)/kde-plasma-framework-keyboard-brightness.conf
	sudo modprobe uleds
	sudo systemctl daemon-reload
	sudo systemctl enable --now kde-plasma-framework-keyboard-brightness.service

uninstall:
	-sudo systemctl disable --now kde-plasma-framework-keyboard-brightness.service 2>/dev/null
	sudo rm -f $(PREFIX)/bin/kde-plasma-framework-keyboard-brightness
	sudo rm -f $(SYSTEMD_DIR)/kde-plasma-framework-keyboard-brightness.service
	sudo rm -f $(MODULES_LOAD_DIR)/kde-plasma-framework-keyboard-brightness.conf
	sudo systemctl daemon-reload

clean:
	cargo clean
