import XCTest
@testable import Poo

final class SetupTests: XCTestCase {
    func testProjectsCountOnlyInsideTheirRoot() {
        XCTAssertTrue(Onboarding.path("/Users/a/dev/app", isIn: "/Users/a/dev"))
        XCTAssertTrue(Onboarding.path("/Users/a/dev", isIn: "/Users/a/dev/"))
        XCTAssertFalse(Onboarding.path("/Users/a/dev2/app", isIn: "/Users/a/dev"))
        XCTAssertTrue(Onboarding.path(NSHomeDirectory() + "/code/x", isIn: "~/code"))
    }

    func testGuardNotificationSaysWhenItWentFurther() {
        let plain = LowDiskGuard.freedBody(free: 30_000_000_000, message: "")
        XCTAssertFalse(plain.contains("builds you use"))
        let escalated = LowDiskGuard.freedBody(free: 30_000_000_000,
                                               message: "still below 5G after cleaning what nothing uses, so it also cleaned items in use")
        XCTAssertTrue(escalated.hasSuffix("They come back when you rebuild."))
        // A snapshot or read-only note is not an escalation.
        XCTAssertFalse(LowDiskGuard.freedBody(free: 1, message: "local snapshots hold some of it").contains("builds you use"))
    }
}
