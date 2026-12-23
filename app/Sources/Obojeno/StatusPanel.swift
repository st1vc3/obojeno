import AppKit
import Observation
import SwiftUI

@MainActor
final class StatusPanel: NSObject {
    private let model: AppModel
    private let item = NSStatusBar.system.statusItem(withLength: NSStatusItem.squareLength)
    private let panel = GlassPanel()
    private let glass = NSGlassEffectView()
    private let host: NSHostingController<AnyView>
    private var sizeObservation: NSKeyValueObservation?
    private var closedAt = Date.distantPast
    private var welcomed = false

    static let cornerRadius: CGFloat = 26

    init(model: AppModel) {
        self.model = model
        let settings = ProcessInfo.processInfo.environment["OBOJENO_OPEN"] == "settings"
        host = NSHostingController(rootView: AnyView(PopoverView(startWithSettings: settings).environment(model)))
        super.init()
        host.sizingOptions = [.preferredContentSize]
        glass.style = .clear
        glass.cornerRadius = Self.cornerRadius
        glass.contentView = host.view
        panel.contentView = glass
        panel.onClose = { [weak self] in
            self?.closedAt = Date()
            if NSApp.windows.allSatisfy({ !$0.isVisible || $0.level == .statusBar }) { NSApp.hide(nil) }
        }
        sizeObservation = host.observe(\.preferredContentSize) { [weak self] _, _ in
            MainActor.assumeIsolated { self?.fitToContent() }
        }
        if let button = item.button {
            button.target = self
            button.action = #selector(clicked)
            button.sendAction(on: [.leftMouseUp, .rightMouseUp])
            button.setAccessibilityLabel("obojeno")
        }
        updateIcon()
        welcomeOnFirstRun()
        if ProcessInfo.processInfo.environment["OBOJENO_OPEN"] != nil {
            DispatchQueue.main.asyncAfter(deadline: .now() + 1.5) { [weak self] in self?.open() }
        }
    }

    /// Follows the wallpaper's color.
    private func updateIcon() {
        withObservationTracking {
            item.button?.image = MenuBarIcon.image(source: model.state?.palette.source)
        } onChange: { [weak self] in
            Task { @MainActor in self?.updateIcon() }
        }
    }

    /// Opens the panel by itself once on the first run, so the welcome is
    /// seen without finding the menu bar item first.
    private func welcomeOnFirstRun() {
        let needsWelcome = withObservationTracking {
            model.needsWelcome
        } onChange: { [weak self] in
            Task { @MainActor in self?.welcomeOnFirstRun() }
        }
        guard needsWelcome, !welcomed else { return }
        welcomed = true
        open()
    }

    /// A right or Control-click shows the item's menu, any other click
    /// the panel.
    @objc private func clicked() {
        guard let event = NSApp.currentEvent,
            event.type == .rightMouseUp || event.modifierFlags.contains(.control)
        else { return toggle() }
        if panel.isVisible { panel.close() }
        let menu = NSMenu()
        menu.addItem(withTitle: "Quit obojeno", action: #selector(NSApplication.terminate(_:)), keyEquivalent: "q")
        item.menu = menu
        item.button?.performClick(nil)
        item.menu = nil
    }

    private func toggle() {
        if panel.isVisible {
            panel.close()
        } else if Date().timeIntervalSince(closedAt) > 0.25 {
            open()
        }
    }

    private func open() {
        fitToContent()
        panel.alphaValue = 0
        NSApp.activate()
        panel.makeKeyAndOrderFront(nil)
        NSAnimationContext.runAnimationGroup { context in
            context.duration = 0.15
            panel.animator().alphaValue = 1
        }
    }

    /// Sizes the panel to its content, hanging below the menu bar item and
    /// kept on screen.
    private func fitToContent() {
        let size = host.preferredContentSize
        guard size.width > 0, size.height > 0,
            let button = item.button, let window = button.window, let screen = window.screen
        else { return }
        let anchor = window.convertToScreen(button.convert(button.bounds, to: nil))
        let area = screen.visibleFrame
        let x = min(max(anchor.midX - size.width / 2, area.minX + 8), area.maxX - size.width - 8)
        let top = anchor.minY - 6
        panel.setFrame(NSRect(x: x, y: top - size.height, width: size.width, height: size.height), display: true)
    }
}

/// Borderless and clear, so only the glass shows; it takes keys (shortcut
/// recording, Escape) and closes when it loses them, like a menu.
private final class GlassPanel: NSPanel {
    var onClose: (() -> Void)?

    init() {
        super.init(
            contentRect: .zero, styleMask: [.borderless, .nonactivatingPanel], backing: .buffered, defer: true)
        level = .popUpMenu
        isOpaque = false
        backgroundColor = .clear
        hasShadow = true
        isReleasedWhenClosed = false
        hidesOnDeactivate = false
        collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary, .transient, .ignoresCycle]
    }

    override var canBecomeKey: Bool { true }

    override func resignKey() {
        super.resignKey()
        if attachedSheet == nil { close() }
    }

    override func cancelOperation(_ sender: Any?) { close() }

    override func close() {
        guard isVisible else { return }
        super.close()
        onClose?()
    }
}
