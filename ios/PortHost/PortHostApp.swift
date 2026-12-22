import UIKit
import AVFAudio

/// Minimal fullscreen UIKit host controller embedding `MetalSurfaceView`,
/// multi-touch XInput `TouchOverlayView`, native hardware/software `NativeKeyboardBridge`,
/// and launching the universal `port-loader` runtime on a background thread.
final class PortViewController: UIViewController {
    private let metalView = MetalSurfaceView(frame: .zero)
    private let touchOverlay = TouchOverlayView(frame: .zero)
    private var keyboardBridge: NativeKeyboardBridge?
    private var launched = false
    private var hasPresentedFrame = false
    private var lastErrorCheckTime: TimeInterval = 0
    private let spinner = UIActivityIndicatorView(style: .large)
    private let statusLabel = UILabel()
    private let copyButton = UIButton(type: .system)
    private let status = UIStackView()

    func setActive(_ active: Bool) {
        port_ios_set_active(active)
        metalView.setActive(active)
    }

    private func showFailure(_ message: String) {
        metalView.onFrameTick = nil
        spinner.stopAnimating()
        let path = port_ios_log_path().map { String(cString: $0) }
        statusLabel.text = "Unable to run game\n\n" + String(message.prefix(240)) +
            "\n\n" + (path ?? "Log unavailable")
        copyButton.isHidden = false
        copyButton.setTitle(path == nil ? "Copy error" : "Copy log path", for: .normal)
        copyButton.addAction(UIAction { _ in
            UIPasteboard.general.string = path ?? message
        }, for: .touchUpInside)
        status.isHidden = false
    }

    override func loadView() {
        let root = UIView(frame: .zero)
        root.backgroundColor = .black
        root.isMultipleTouchEnabled = true

        metalView.autoresizingMask = [.flexibleWidth, .flexibleHeight]
        root.addSubview(metalView)

        touchOverlay.autoresizingMask = [.flexibleWidth, .flexibleHeight]
        root.addSubview(touchOverlay)

        status.axis = .vertical
        status.spacing = 12
        status.alignment = .center
        status.backgroundColor = UIColor.black.withAlphaComponent(0.9)
        status.isLayoutMarginsRelativeArrangement = true
        status.layoutMargins = UIEdgeInsets(top: 16, left: 24, bottom: 16, right: 24)
        status.layer.cornerRadius = 16
        statusLabel.font = .preferredFont(forTextStyle: .body)
        statusLabel.textColor = .white
        statusLabel.textAlignment = .center
        statusLabel.numberOfLines = 0
        statusLabel.text = "Starting game…"
        spinner.color = .white
        spinner.startAnimating()
        copyButton.isHidden = true
        status.addArrangedSubview(spinner)
        status.addArrangedSubview(statusLabel)
        status.addArrangedSubview(copyButton)
        status.translatesAutoresizingMaskIntoConstraints = false
        root.addSubview(status)
        NSLayoutConstraint.activate([
            status.centerXAnchor.constraint(equalTo: root.centerXAnchor),
            status.centerYAnchor.constraint(equalTo: root.centerYAnchor),
            status.widthAnchor.constraint(lessThanOrEqualTo: root.safeAreaLayoutGuide.widthAnchor, multiplier: 0.9),
            status.heightAnchor.constraint(lessThanOrEqualTo: root.safeAreaLayoutGuide.heightAnchor)
        ])
        metalView.onFrameTick = { [weak self] in
            guard let self else { return }
            if hasPresentedFrame {
                let now = ProcessInfo.processInfo.systemUptime
                guard now - lastErrorCheckTime >= 0.75 else { return }
                lastErrorCheckTime = now
                if let error = port_ios_error() {
                    showFailure(String(cString: error))
                }
                return
            }
            if let error = port_ios_error() {
                showFailure(String(cString: error))
            } else if !status.isHidden && port_ios_has_frame() {
                spinner.stopAnimating()
                status.isHidden = true
                hasPresentedFrame = true
                lastErrorCheckTime = ProcessInfo.processInfo.systemUptime
            }
        }
        view = root
    }

    override func viewDidLoad() {
        super.viewDidLoad()
        PhoneHapticsBridge.shared.start()

        let kb = NativeKeyboardBridge(hostView: view)
        kb.onStatusChanged = { [weak self] status in
            self?.touchOverlay.updateKeyboardStatus(status)
        }
        touchOverlay.onKeyboardToggle = { [weak kb] in
            kb?.toggleSoftKeyboard()
        }
        touchOverlay.onModeChanged = { [weak self] mode in
            self?.metalView.touchAsMouseEnabled = (mode == .touchMouse)
        }
        metalView.touchAsMouseEnabled = (touchOverlay.mode == .touchMouse)
        touchOverlay.onHapticsToggle = {
            PhoneHapticsBridge.shared.setEnabled(!PhoneHapticsBridge.shared.isEnabled)
        }
        touchOverlay.updateKeyboardStatus(kb.status)
        keyboardBridge = kb
    }

    override var canBecomeFirstResponder: Bool { true }
    override var prefersStatusBarHidden: Bool { true }
    override var prefersHomeIndicatorAutoHidden: Bool { true }
    override var preferredScreenEdgesDeferringSystemGestures: UIRectEdge { .all }
    override var supportedInterfaceOrientations: UIInterfaceOrientationMask {
        traitCollection.userInterfaceIdiom == .pad ? .all : .landscape
    }

    override func viewDidLayoutSubviews() {
        super.viewDidLayoutSubviews()
        metalView.frame = view.bounds
        touchOverlay.frame = view.bounds
    }

    override func viewDidAppear(_ animated: Bool) {
        super.viewDidAppear(animated)
        UIApplication.shared.isIdleTimerDisabled = true
        becomeFirstResponder()
        guard !launched else { return }
        launched = true

        // Pin the signed cache even if its entire directory goes missing.
        // The runner checks its contents and device/Simulator target at boot.
        if let namespace = Bundle.main.object(forInfoDictionaryKey: "PortShaderNamespace") as? String {
            setenv("PORT_REQUIRED_SHADER_NAMESPACE", namespace, 1)
        }

        // Pass NULL to auto-discover `<App>.app/game.toml`, `<App>.app/Game`,
        // `<App>.app/ShaderCache`, and `~/Library/Application Support/Translator`.
        let rc = port_ios_start_background(nil)
        if rc != 0 {
            showFailure("Runtime startup failed (\(rc))")
        }
    }

    override func pressesBegan(_ presses: Set<UIPress>, with event: UIPressesEvent?) {
        if keyboardBridge?.handlePressesBegan(presses) == true {
            return
        }
        super.pressesBegan(presses, with: event)
    }

    override func pressesEnded(_ presses: Set<UIPress>, with event: UIPressesEvent?) {
        if keyboardBridge?.handlePressesEnded(presses) == true {
            return
        }
        super.pressesEnded(presses, with: event)
    }

    override func pressesCancelled(_ presses: Set<UIPress>, with event: UIPressesEvent?) {
        if keyboardBridge?.handlePressesEnded(presses) == true {
            return
        }
        super.pressesCancelled(presses, with: event)
    }
}

/// Modern `UIWindowSceneDelegate` (required on iOS 26/27+ SDKs).
final class PortSceneDelegate: UIResponder, UIWindowSceneDelegate {
    var window: UIWindow?

    func scene(
        _ scene: UIScene,
        willConnectTo session: UISceneSession,
        options connectionOptions: UIScene.ConnectionOptions
    ) {
        guard let windowScene = scene as? UIWindowScene else { return }
        let win = UIWindow(windowScene: windowScene)
        win.rootViewController = PortViewController()
        win.makeKeyAndVisible()
        self.window = win
        let center = NotificationCenter.default
        center.addObserver(self, selector: #selector(interruption(_:)),
                           name: AVAudioSession.interruptionNotification, object: nil)
        center.addObserver(self, selector: #selector(routeChanged(_:)),
                           name: AVAudioSession.routeChangeNotification, object: nil)
    }

    private var controller: PortViewController? { window?.rootViewController as? PortViewController }
    private var active = false
    private var interrupted = false
    private let audio = DispatchQueue(label: "PortHost.audio")

    private func updateAudio() {
        let resume = active && !interrupted
        audio.async {
            port_ios_set_audio_active(false)
            guard resume else { return }
            do {
                try AVAudioSession.sharedInstance().setActive(true)
                port_ios_set_audio_active(true)
            } catch {
                NSLog("PortHost audio activation failed: %@", error.localizedDescription)
            }
        }
    }

    @objc private func interruption(_ note: Notification) {
        guard let raw = note.userInfo?[AVAudioSessionInterruptionTypeKey] as? UInt else { return }
        DispatchQueue.main.async { [weak self] in
            self?.interrupted = raw == AVAudioSession.InterruptionType.began.rawValue
            self?.updateAudio()
        }
    }

    @objc private func routeChanged(_ note: Notification) {
        DispatchQueue.main.async { [weak self] in self?.updateAudio() }
    }

    func sceneWillResignActive(_ scene: UIScene) {
        active = false
        controller?.setActive(false)
        updateAudio()
    }

    func sceneDidEnterBackground(_ scene: UIScene) {
        controller?.setActive(false)
        port_ios_drain_gpu()
    }

    func sceneWillEnterForeground(_ scene: UIScene) {
        // Stay paused until UIKit permits rendering.
        controller?.setActive(false)
    }

    func sceneDidBecomeActive(_ scene: UIScene) {
        active = true
        controller?.setActive(true)
        updateAudio()
    }

    func sceneDidDisconnect(_ scene: UIScene) {
        NotificationCenter.default.removeObserver(self)
        controller?.setActive(false)
        PhoneHapticsBridge.shared.stop()
        port_ios_detach_surface()
    }
}

@main
final class PortAppDelegate: UIResponder, UIApplicationDelegate {
    private var memoryPressureSource: DispatchSourceMemoryPressure?

    func application(
        _ application: UIApplication,
        didFinishLaunchingWithOptions launchOptions: [UIApplication.LaunchOptionsKey: Any]? = nil
    ) -> Bool {
        application.isIdleTimerDisabled = true
        NotificationCenter.default.addObserver(
            self,
            selector: #selector(thermalStateDidChange(_:)),
            name: ProcessInfo.thermalStateDidChangeNotification,
            object: nil
        )
        let source = DispatchSource.makeMemoryPressureSource(
            eventMask: [.warning, .critical],
            queue: .main
        )
        source.setEventHandler { [weak self, weak source] in
            guard let self, let event = source?.data else { return }
            if event.contains(.critical) {
                NSLog("PortHost: critical memory pressure; notifying runtime")
                self.handleMemoryWarning()
            } else if event.contains(.warning) {
                NSLog("PortHost: warning memory pressure; notifying runtime")
                self.handleMemoryWarning()
            }
        }
        source.resume()
        memoryPressureSource = source
        return true
    }

    private func handleMemoryWarning() {
        port_ios_memory_warning()
    }

    @objc private func thermalStateDidChange(_ note: Notification) {
        let state = ProcessInfo.processInfo.thermalState
        let label: String
        switch state {
        case .nominal: label = "nominal"
        case .fair: label = "fair"
        case .serious: label = "serious"
        case .critical: label = "critical"
        @unknown default: label = "unknown(\(state.rawValue))"
        }
        NSLog("PortHost: thermal state changed to %@", label)
    }

    func application(
        _ application: UIApplication,
        configurationForConnecting connectingSceneSession: UISceneSession,
        options: UIScene.ConnectionOptions
    ) -> UISceneConfiguration {
        let config = UISceneConfiguration(
            name: "Default Configuration",
            sessionRole: connectingSceneSession.role
        )
        config.delegateClass = PortSceneDelegate.self
        return config
    }

    func applicationDidReceiveMemoryWarning(_ application: UIApplication) {
        handleMemoryWarning()
    }

    func applicationWillTerminate(_ application: UIApplication) {
        NotificationCenter.default.removeObserver(
            self,
            name: ProcessInfo.thermalStateDidChangeNotification,
            object: nil
        )
        memoryPressureSource?.cancel()
        memoryPressureSource = nil
        PhoneHapticsBridge.shared.stop()
        port_ios_request_exit(0)
    }
}
