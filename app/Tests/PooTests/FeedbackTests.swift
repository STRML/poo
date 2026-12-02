import XCTest
@testable import Poo

final class FeedbackTests: XCTestCase {
    func testIssueURLOpensBlankForm() {
        XCTAssertEqual(ProblemReport.issueURL.absoluteString, "https://github.com/morajabi/poo/issues/new")
    }
}
