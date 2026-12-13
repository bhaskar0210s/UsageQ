APP       := UsageQ
VERSION   := 2.0.0
BUILD     := build
BUNDLE    := $(BUILD)/$(APP).app
ICON      := resources/$(APP).icns
PREFIX    ?= /Applications
BINDIR    ?= $(HOME)/.local/bin

MIN_MACOS := 26.0
export MACOSX_DEPLOYMENT_TARGET := $(MIN_MACOS)
# Compiled into both binaries (usageq --version, the API user agent); cargo rebuilds when it changes.
export UQ_VERSION := $(VERSION)

# Cargo works out what changed; its output is copied into the bundle only when it relinks.
CARGO_APP := target/release/usageq-app
CARGO_CLI := target/release/usageq

CONTENTS  := $(BUNDLE)/Contents
BUNDLED   := $(CONTENTS)/MacOS/$(APP) $(CONTENTS)/Helpers/usageq $(CONTENTS)/Info.plist \
             $(CONTENTS)/Resources/en.lproj/InfoPlist.strings $(CONTENTS)/Resources/$(APP).icns $(CONTENTS)/PkgInfo

# Waits for a running copy to quit first: `open` fails while it is still exiting.
STOP      := pkill -x $(APP) && while pgrep -x $(APP) >/dev/null; do sleep 0.1; done; true

.PHONY: all app cli dev test leakcheck clicktest icon install uninstall run clean FORCE

all: app cli

app: $(BUILD)/.signed
cli: $(BUILD)/usageq

$(CARGO_APP): FORCE
	@cargo build --release --locked --bins

$(CARGO_CLI): $(CARGO_APP)
	@:

# Ad-hoc sign only when something in the bundle changed.
$(BUILD)/.signed: $(BUNDLED)
	@codesign --force --sign - $(CONTENTS)/Helpers/usageq
	@codesign --force --sign - $(BUNDLE)
	@touch $@
	@echo "Built $(BUNDLE) ($$(du -sh $(BUNDLE) | cut -f1))"

$(CONTENTS)/MacOS/$(APP): $(CARGO_APP)
	@mkdir -p $(@D)
	@cp $< $@

$(CONTENTS)/Helpers/usageq: $(CARGO_CLI)
	@mkdir -p $(@D)
	@cp $< $@

$(CONTENTS)/Info.plist: Info.plist Makefile
	@mkdir -p $(@D)
	@sed 's/__VERSION__/$(VERSION)/g' $< > $@

$(CONTENTS)/Resources/en.lproj/InfoPlist.strings: resources/InfoPlist.strings
	@mkdir -p $(@D)
	@cp $< $@

$(CONTENTS)/Resources/$(APP).icns: $(ICON)
	@mkdir -p $(@D)
	@cp $< $@

$(CONTENTS)/PkgInfo:
	@mkdir -p $(@D)
	@printf 'APPL????' > $@

$(BUILD)/usageq: $(CARGO_CLI)
	@mkdir -p $(@D)
	@cp $< $@

# Unit tests for the data layer.
test:
	@cargo test --locked

# Dev build: with symbols and test hooks (--soak N, --click-test, --notify-test, --render out.png
# [--dark], --render-bar out.png). Built apart in target/dev, so it never replaces the release build.
DEV := $(BUILD)/dev/$(APP).app
dev: $(CARGO_CLI) Info.plist dev.entitlements $(ICON)
	@CARGO_PROFILE_RELEASE_STRIP=none cargo build --release --locked --features dev --target-dir target/dev --bin usageq-app
	@mkdir -p $(DEV)/Contents/MacOS $(DEV)/Contents/Resources
	@cp $(ICON) $(DEV)/Contents/Resources/$(APP).icns
	@cp target/dev/release/usageq-app $(DEV)/Contents/MacOS/$(APP)
	@sed 's/__VERSION__/$(VERSION)-dev/g' Info.plist > $(DEV)/Contents/Info.plist
	@codesign --force --sign - --entitlements dev.entitlements $(DEV)
	@cp $(CARGO_CLI) $(BUILD)/dev/usageq
	@codesign --force --sign - --entitlements dev.entitlements $(BUILD)/dev/usageq

# Leak check: the CLI once, then the app through 100 cycles of hover and Settings on demo numbers
# (no API calls, so the usage endpoint's rate limit is never hit). Quits a running UsageQ.
# The app run always lists objects from AppIntents' NSXPCConnection, which an empty AppKit app
# reports too, so its exit status is ignored.
leakcheck: dev
	@$(STOP)
	MallocStackLogging=1 leaks --atExit -- $(BUILD)/dev/usageq
	-MallocStackLogging=1 leaks --atExit -- $(DEV)/Contents/MacOS/$(APP) --soak 100 --demo

# Click test: opens the menu on demo data and uses the card (Settings, typing in Notify at, a refresh
# interval, Done, hover), then checks that the power button and ⌘Q quit. Quits a running UsageQ.
clicktest: dev
	@$(STOP)
	$(DEV)/Contents/MacOS/$(APP) --click-test
	$(DEV)/Contents/MacOS/$(APP) --click-test quit && echo "pass  the power button quits"
	$(DEV)/Contents/MacOS/$(APP) --click-test cmdq && echo "pass  ⌘Q quits"

# Redraws the app icon (resources/UsageQ.icns) with tools/icon.rs.
icon: tools/icon.rs
	@rm -rf $(BUILD)/icon.iconset && mkdir -p $(BUILD)/icon.iconset
	@cargo run --release --locked --example icon -- $(BUILD)/icon.iconset
	@iconutil -c icns $(BUILD)/icon.iconset -o $(ICON)
	@echo "Wrote $(ICON)"

install: app
	@$(STOP)
	rm -rf "$(PREFIX)/$(APP).app"
	ditto $(BUNDLE) "$(PREFIX)/$(APP).app"
	@mkdir -p "$(BINDIR)"
	ln -sf "$(PREFIX)/$(APP).app/Contents/Helpers/usageq" "$(BINDIR)/usageq"
	open "$(PREFIX)/$(APP).app"
	@echo "Installed $(PREFIX)/$(APP).app and $(BINDIR)/usageq"

uninstall:
	@$(STOP)
	rm -rf "$(PREFIX)/$(APP).app" "$(BINDIR)/usageq"

run: app
	@$(STOP)
	open $(BUNDLE)

clean:
	rm -rf $(BUILD) target
