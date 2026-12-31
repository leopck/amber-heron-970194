import CoreGraphics
import Testing
@testable import AgentHubKit

struct RemoteViewportTests {
    // A 1920x1080 desktop on a 390x844 portrait phone: fitted to the width, 0.203 points per pixel, centred vertically.
    let screen = PixelSize(width: 1920, height: 1080)
    let bounds = CGSize(width: 390, height: 844)

    @Test func centreOfTheViewIsTheCentreOfTheScreen() {
        let viewport = RemoteViewport(screen: screen, bounds: bounds)
        #expect(viewport.remotePoint(CGPoint(x: 195, y: 422)) == RemotePoint(x: 960, y: 540))
    }

    @Test func pointsInTheLetterboxAreOutsideThePicture() {
        let viewport = RemoteViewport(screen: screen, bounds: bounds)
        #expect(!viewport.contains(CGPoint(x: 195, y: 100)))
        #expect(viewport.contains(CGPoint(x: 195, y: 422)))
    }

    @Test func dragPastTheEdgeStaysOnTheScreen() {
        let viewport = RemoteViewport(screen: screen, bounds: bounds)
        #expect(viewport.remotePoint(CGPoint(x: -50, y: 2000)) == RemotePoint(x: 0, y: 1079))
    }

    @Test func zoomKeepsThePixelUnderTheFingers() {
        var viewport = RemoteViewport(screen: screen, bounds: bounds)
        let anchor = CGPoint(x: 300, y: 400)
        let before = viewport.remotePoint(anchor)
        viewport.zoom(by: 5, around: anchor)
        let after = viewport.remotePoint(anchor)
        #expect(abs(after.x - before.x) <= 1 && abs(after.y - before.y) <= 1)
        #expect(viewport.zoom == 5)
    }

    @Test func zoomIsLimited() {
        var viewport = RemoteViewport(screen: screen, bounds: bounds)
        viewport.zoom(by: 100, around: .zero)
        #expect(viewport.zoom == RemoteViewport.maxZoom)
        viewport.zoom(by: 0.001, around: .zero)
        #expect(viewport.zoom == 1)
        #expect(viewport.offset == .zero)
    }

    @Test func panStopsWhereThePictureEdgeMeetsTheViewEdge() {
        var viewport = RemoteViewport(screen: screen, bounds: bounds)
        viewport.zoom(by: 2, around: CGPoint(x: 195, y: 422))
        viewport.pan(by: CGSize(width: 10_000, height: 0))
        #expect(viewport.pictureFrame.minX == 0)
        viewport.pan(by: CGSize(width: -20_000, height: 0))
        #expect(abs(viewport.pictureFrame.maxX - bounds.width) < 0.001)
    }

    @Test func aPictureShorterThanTheViewStaysCentredVertically() {
        var viewport = RemoteViewport(screen: screen, bounds: bounds)
        viewport.zoom(by: 3, around: CGPoint(x: 300, y: 330))
        #expect(abs(viewport.pictureFrame.midY - bounds.height / 2) < 0.001)
    }

    @Test func aPictureSmallerThanTheViewCannotBeMoved() {
        var viewport = RemoteViewport(screen: screen, bounds: bounds)
        viewport.pan(by: CGSize(width: 50, height: 50))
        #expect(viewport.offset == .zero)
    }
}
