#if FERRODECK_CARPLAY
import CarPlay
import Foundation
import Observation

@MainActor final class CarScene: NSObject, CPTemplateApplicationSceneDelegate {
    static let player = Player()
    private var controller: CPInterfaceController?
    private var loading: Task<Void, Never>?

    func templateApplicationScene(_ scene: CPTemplateApplicationScene, didConnect controller: CPInterfaceController) {
        self.controller = controller
        Self.player.installCommands()
        let queue = Self.item(Display.text("Queue")) { [weak self] in
            self?.tracks(Self.player.queue, title: Display.text("Queue"), revision: nil)
        }
        let lists = Self.item(Display.text("Playlists")) { [weak self] in self?.playlists() }
        let root = CPListTemplate(title: "FerroDeck", sections: [CPListSection(items: [queue, lists])])
        controller.setRootTemplate(root, animated: false, completion: nil)
    }

    func templateApplicationScene(_ scene: CPTemplateApplicationScene,
                                  didDisconnectInterfaceController controller: CPInterfaceController) {
        loading?.cancel()
        self.controller = nil
    }

    private static func item(_ title: String, detail: String? = nil, action: @escaping () -> Void) -> CPListItem {
        let row = CPListItem(text: title, detailText: detail)
        row.handler = { _, complete in
            action()
            complete()
        }
        return row
    }

    private func fill(_ list: CPListTemplate, page: Int = 0, count: Int, row: @escaping (Int) -> CPListItem) {
        let range = Display.carRows(page: page, count: count, limit: CPListTemplate.maximumItemCount)
        var rows = range.map(row)
        func link(_ title: String, _ target: Int) -> CPListItem {
            Self.item(Display.text(title)) { [weak self, weak list] in
                if let list { self?.fill(list, page: target, count: count, row: row) }
            }
        }
        if range.lowerBound > 0 { rows.insert(link("Previous page", page - 1), at: 0) }
        if range.upperBound < count { rows.append(link("Next page", page + 1)) }
        list.emptyViewTitleVariants = [Display.text("No results.")]
        list.showsSpinnerWhileEmpty = false
        list.updateSections([CPListSection(items: rows)])
    }

    private func playlists() {
        let list = CPListTemplate(title: Display.text("Playlists"), sections: [])
        list.showsSpinnerWhileEmpty = true
        controller?.pushTemplate(list, animated: true, completion: nil)
        loading?.cancel()
        loading = Task { [weak self, weak list] in
            do {
                let revision = Self.player.playlistRevision
                let library = try await Store.shared.library()
                let saved = try await Task.detached { try library.lists() }.value
                guard !Task.isCancelled, let self, let list else { return }
                self.fill(list, count: saved.count) { [weak self] index in
                    let entry = saved[index]
                    return Self.item(entry.name) { [weak self] in
                        self?.tracks(entry.tracks, title: entry.name, revision: revision)
                    }
                }
            } catch {
                list?.emptyViewTitleVariants = [Display.text("Couldn’t process the playlist.")]
                list?.showsSpinnerWhileEmpty = false
            }
        }
    }

    private func tracks(_ tracks: [MusicTrack], title: String, revision: Int?) {
        let list = CPListTemplate(title: title, sections: [])
        fill(list, count: tracks.count) { [weak self, weak list] index in
            let track = tracks[index]
            return Self.item(track.title, detail: track.artist) { [weak self, weak list] in
                guard let self, let list, !Self.player.busy else { return }
                guard revision.map({ $0 == Self.player.playlistRevision }) ?? (Self.player.queue == tracks) else {
                    list.emptyViewTitleVariants = [Display.text("This action is unavailable.")]
                    list.updateSections([])
                    return
                }
                if revision != nil { Self.player.loadTracks(tracks, start: index) }
                else { Self.player.select(index) }
                self.showPlayer(from: list)
            }
        }
        controller?.pushTemplate(list, animated: true, completion: nil)
    }

    private func showPlayer(from list: CPListTemplate) {
        guard controller?.topTemplate === list else { return }
        if Self.player.busy {
            _ = withObservationTracking { Self.player.busy } onChange: { [weak self, weak list] in
                Task { @MainActor in
                    if let list { self?.showPlayer(from: list) }
                }
            }
        } else if Self.player.playing {
            controller?.pushTemplate(CPNowPlayingTemplate.shared, animated: true, completion: nil)
        } else {
            list.emptyViewTitleVariants = [Display.text("The audio file or output device is unavailable. Try again.")]
            list.updateSections([])
        }
    }
}
#endif
