import SwiftUI
import XCTest
@testable import Poo

final class TextSizeTests: XCTestCase {
    func testStepsStopAtEitherEnd() {
        XCTAssertNil(TextSize.standard.step(-1))
        XCTAssertEqual(TextSize.standard.step(1), .large)
        XCTAssertEqual(TextSize.larger.step(1), .largest)
        XCTAssertNil(TextSize.largest.step(1))
    }

    func testSizesMatchTheConfigValues() {
        // config.toml's app.text_size accepts exactly these (src/ops.rs check_config).
        XCTAssertEqual(TextSize.allCases.map(\.rawValue), ["default", "large", "larger", "largest"])
        XCTAssertEqual(TextSize.allCases.map(\.scale), [1, 1.15, 1.3, 1.5])
    }

    func testDefaultSizeIsTheSystemFont() {
        XCTAssertEqual(Font.scaled(.caption, 1), .caption)
        XCTAssertEqual(Font.scaled(.callout, 1, weight: .semibold), .callout.weight(.semibold))
        XCTAssertEqual(Font.scaled(.caption, 1.5), .system(size: 15, weight: .regular, design: .default))
        XCTAssertEqual(Font.scaled(.headline, 1.15), .system(size: 15, weight: .bold, design: .default))
    }
}
