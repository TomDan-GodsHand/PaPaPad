// PaPaPad Fcitx Bidirectional Bridge (Task 2A)
//
// 1. 观察 fcitx5 的焦点、输入法切换与候选词 UI 更新，通过本地 Unix datagram socket
//    ($XDG_RUNTIME_DIR/papapad-fcitx-focus.sock) 向 PaPaPad 推送紧凑 UTF-8 JSON 快照。
// 2. 监听本地 Unix datagram socket ($XDG_RUNTIME_DIR/papapad-fcitx-cmd.sock)，
//    接收来自 PaPaPad Fluent 2 平板软键盘的命令（toggle / select <idx> / page_prev / page_next / query）。
// 全程不占用 input-method-v2，零额外守护进程。

#include <fcitx/addonfactory.h>
#include <fcitx/addoninstance.h>
#include <fcitx/addonmanager.h>
#include <fcitx/candidatelist.h>
#include <fcitx/event.h>
#include <fcitx/inputcontext.h>
#include <fcitx/inputpanel.h>
#include <fcitx/instance.h>
#include <fcitx-utils/event.h>
#include <fcitx-utils/handlertable.h>

#include <algorithm>
#include <cerrno>
#include <cstddef>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <memory>
#include <string>
#include <sys/socket.h>
#include <sys/un.h>
#include <unistd.h>
#include <vector>

namespace {

constexpr char kFocusSocketName[] = "/papapad-fcitx-focus.sock";
constexpr char kCmdSocketName[] = "/papapad-fcitx-cmd.sock";
constexpr int kMaxCandidates = 9;

std::string json_escape(const std::string &input) {
    std::string out;
    out.reserve(input.size() + 8);
    for (unsigned char ch : input) {
        switch (ch) {
        case '"':
            out += "\\\"";
            break;
        case '\\':
            out += "\\\\";
            break;
        case '\b':
            out += "\\b";
            break;
        case '\f':
            out += "\\f";
            break;
        case '\n':
            out += "\\n";
            break;
        case '\r':
            out += "\\r";
            break;
        case '\t':
            out += "\\t";
            break;
        default:
            if (ch < 0x20) {
                char buf[7];
                std::snprintf(buf, sizeof(buf), "\\u%04x", ch);
                out += buf;
            } else {
                out.push_back(static_cast<char>(ch));
            }
            break;
        }
    }
    return out;
}

std::string fallback_im_label(const std::string &im_name) {
    if (im_name.empty()) {
        return "EN";
    }
    if (im_name.find("keyboard") != std::string::npos) {
        return "EN";
    }
    return "中";
}

class PapapadFcitxBridge final : public fcitx::AddonInstance {
public:
    explicit PapapadFcitxBridge(fcitx::Instance *instance) : instance_(instance) {
        const char *runtime = std::getenv("XDG_RUNTIME_DIR");
        if (!runtime || !*runtime) {
            return;
        }
        setup_focus_socket(std::string(runtime) + kFocusSocketName);
        setup_cmd_socket(std::string(runtime) + kCmdSocketName);

        handlers_.emplace_back(instance_->watchEvent(
            fcitx::EventType::InputContextFocusIn, fcitx::EventWatcherPhase::Default,
            [this](fcitx::Event &event) {
                auto &ic_event = static_cast<fcitx::InputContextEvent &>(event);
                push_state(ic_event.inputContext(), true);
            }));

        handlers_.emplace_back(instance_->watchEvent(
            fcitx::EventType::InputContextFocusOut, fcitx::EventWatcherPhase::Default,
            [this](fcitx::Event &) { push_unfocused(); }));

        handlers_.emplace_back(instance_->watchEvent(
            fcitx::EventType::InputContextUpdateUI, fcitx::EventWatcherPhase::Default,
            [this](fcitx::Event &event) {
                auto &ui_event = static_cast<fcitx::InputContextUpdateUIEvent &>(event);
                if (ui_event.component() != fcitx::UserInterfaceComponent::InputPanel &&
                    ui_event.component() != fcitx::UserInterfaceComponent::StatusArea) {
                    return;
                }
                auto *ic = ui_event.inputContext();
                if (ic && ic->hasFocus()) {
                    push_state(ic, true);
                }
            }));

        handlers_.emplace_back(instance_->watchEvent(
            fcitx::EventType::InputContextSwitchInputMethod, fcitx::EventWatcherPhase::Default,
            [this](fcitx::Event &event) {
                auto &ic_event = static_cast<fcitx::InputContextEvent &>(event);
                auto *ic = ic_event.inputContext();
                if (ic && ic->hasFocus()) {
                    push_state(ic, true);
                }
            }));
    }

    ~PapapadFcitxBridge() override {
        cmd_source_.reset();
        if (cmd_fd_ >= 0) {
            ::close(cmd_fd_);
            cmd_fd_ = -1;
        }
        if (!cmd_path_.empty()) {
            ::unlink(cmd_path_.c_str());
        }
        if (focus_fd_ >= 0) {
            ::close(focus_fd_);
            focus_fd_ = -1;
        }
    }

private:
    void setup_focus_socket(const std::string &path) {
        if (path.size() >= sizeof(focus_addr_.sun_path)) {
            return;
        }
        focus_addr_.sun_family = AF_UNIX;
        std::memcpy(focus_addr_.sun_path, path.c_str(), path.size() + 1);
        focus_addr_len_ =
            static_cast<socklen_t>(offsetof(sockaddr_un, sun_path) + path.size() + 1);
        focus_fd_ = ::socket(AF_UNIX, SOCK_DGRAM | SOCK_CLOEXEC, 0);
    }

    void setup_cmd_socket(const std::string &path) {
        if (path.size() >= sizeof(sockaddr_un::sun_path)) {
            return;
        }
        ::unlink(path.c_str());
        int fd = ::socket(AF_UNIX, SOCK_DGRAM | SOCK_NONBLOCK | SOCK_CLOEXEC, 0);
        if (fd < 0) {
            return;
        }
        sockaddr_un addr{};
        addr.sun_family = AF_UNIX;
        std::memcpy(addr.sun_path, path.c_str(), path.size() + 1);
        const socklen_t len =
            static_cast<socklen_t>(offsetof(sockaddr_un, sun_path) + path.size() + 1);
        if (::bind(fd, reinterpret_cast<const sockaddr *>(&addr), len) < 0) {
            ::close(fd);
            return;
        }
        cmd_fd_ = fd;
        cmd_path_ = path;
        cmd_source_ = instance_->eventLoop().addIOEvent(
            cmd_fd_, fcitx::IOEventFlag::In,
            [this](fcitx::EventSourceIO *, int, fcitx::IOEventFlags) {
                drain_commands();
                return true;
            });
    }

    void drain_commands() {
        char buf[256];
        for (;;) {
            const ssize_t n = ::recv(cmd_fd_, buf, sizeof(buf) - 1, MSG_DONTWAIT);
            if (n <= 0) {
                if (n < 0 && errno == EINTR) {
                    continue;
                }
                break;
            }
            buf[n] = '\0';
            std::string cmd(buf, static_cast<size_t>(n));
            while (!cmd.empty() && (cmd.back() == '\n' || cmd.back() == '\r' || cmd.back() == ' ')) {
                cmd.pop_back();
            }
            handle_command(cmd);
        }
    }

    void handle_command(const std::string &cmd) {
        auto *ic = instance_->lastFocusedInputContext();
        if (cmd == "toggle") {
            instance_->toggle();
            ic = instance_->lastFocusedInputContext();
            if (ic && ic->hasFocus()) {
                push_state(ic, true);
            } else {
                push_unfocused();
            }
            return;
        }
        if (cmd == "query") {
            if (ic && ic->hasFocus()) {
                push_state(ic, true);
            } else {
                push_unfocused();
            }
            return;
        }
        if (!ic) {
            return;
        }
        auto list = ic->inputPanel().candidateList();
        if (cmd.rfind("select ", 0) == 0) {
            if (!list) {
                return;
            }
            const int idx = std::atoi(cmd.c_str() + 7);
            if (idx >= 0 && idx < list->size()) {
                list->candidate(idx).select(ic);
                ic->updateUserInterface(fcitx::UserInterfaceComponent::InputPanel, true);
            }
            return;
        }
        if (cmd == "page_prev") {
            if (list) {
                if (auto *pageable = list->toPageable()) {
                    if (pageable->hasPrev()) {
                        pageable->prev();
                        ic->updateUserInterface(fcitx::UserInterfaceComponent::InputPanel, true);
                    }
                }
            }
            return;
        }
        if (cmd == "page_next") {
            if (list) {
                if (auto *pageable = list->toPageable()) {
                    if (pageable->hasNext()) {
                        pageable->next();
                        ic->updateUserInterface(fcitx::UserInterfaceComponent::InputPanel, true);
                    }
                }
            }
            return;
        }
    }

    void push_unfocused() {
        send_json("{\"focused\":false,\"im_name\":\"\",\"im_label\":\"\",\"preedit\":\"\","
                  "\"candidates\":[],\"cursor\":-1,\"has_prev\":false,\"has_next\":false}");
    }

    void push_state(fcitx::InputContext *ic, bool focused) {
        if (!ic || !focused) {
            push_unfocused();
            return;
        }
        const std::string im_name = instance_->inputMethod(ic);
        std::string im_label = instance_->inputMethodLabel(ic);
        if (im_label.empty()) {
            im_label = fallback_im_label(im_name);
        }

        const auto &panel = ic->inputPanel();
        std::string preedit = panel.preedit().toString();
        if (preedit.empty()) {
            preedit = panel.clientPreedit().toString();
        }

        std::string cands_json = "[";
        int cursor = -1;
        bool has_prev = false;
        bool has_next = false;
        if (auto list = panel.candidateList()) {
            cursor = list->cursorIndex();
            const int count = std::min(list->size(), kMaxCandidates);
            for (int i = 0; i < count; ++i) {
                if (i > 0) {
                    cands_json.push_back(',');
                }
                cands_json.push_back('"');
                cands_json += json_escape(list->candidate(i).text().toString());
                cands_json.push_back('"');
            }
            if (auto *pageable = list->toPageable()) {
                has_prev = pageable->hasPrev();
                has_next = pageable->hasNext();
            }
        }
        cands_json.push_back(']');

        std::string payload;
        payload.reserve(256 + cands_json.size() + preedit.size());
        payload += "{\"focused\":true,\"im_name\":\"";
        payload += json_escape(im_name);
        payload += "\",\"im_label\":\"";
        payload += json_escape(im_label);
        payload += "\",\"preedit\":\"";
        payload += json_escape(preedit);
        payload += "\",\"candidates\":";
        payload += cands_json;
        payload += ",\"cursor\":";
        payload += std::to_string(cursor);
        payload += ",\"has_prev\":";
        payload += has_prev ? "true" : "false";
        payload += ",\"has_next\":";
        payload += has_next ? "true" : "false";
        payload.push_back('}');

        send_json(payload);
    }

    void send_json(const std::string &payload) {
        if (focus_fd_ < 0 || focus_addr_len_ == 0) {
            return;
        }
        (void)::sendto(focus_fd_, payload.data(), payload.size(), MSG_DONTWAIT | MSG_NOSIGNAL,
                       reinterpret_cast<const sockaddr *>(&focus_addr_), focus_addr_len_);
    }

    fcitx::Instance *instance_;
    int focus_fd_ = -1;
    sockaddr_un focus_addr_{};
    socklen_t focus_addr_len_ = 0;
    int cmd_fd_ = -1;
    std::string cmd_path_;
    std::unique_ptr<fcitx::EventSourceIO> cmd_source_;
    std::vector<std::unique_ptr<fcitx::HandlerTableEntry<fcitx::EventHandler>>> handlers_;
};

class PapapadFcitxBridgeFactory final : public fcitx::AddonFactory {
public:
    fcitx::AddonInstance *create(fcitx::AddonManager *manager) override {
        return new PapapadFcitxBridge(manager->instance());
    }
};

} // namespace

FCITX_ADDON_FACTORY_V2(papapad_fcitx_bridge, PapapadFcitxBridgeFactory);
