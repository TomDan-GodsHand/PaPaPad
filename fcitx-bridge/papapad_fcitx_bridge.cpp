// PaPaPad Fcitx Focus Bridge (Spike V2)
//
// 观察 fcitx5 的 InputContextFocusIn/Out 事件，通过本地 Unix datagram socket
// ($XDG_RUNTIME_DIR/papapad-fcitx-focus.sock) 把焦点状态 (字节 '1' / '0')
// 发给 PaPaPad。不占用 input-method-v2，也不读取或干扰输入法上下文。

#include <fcitx/addonfactory.h>
#include <fcitx/addoninstance.h>
#include <fcitx/addonmanager.h>
#include <fcitx/event.h>
#include <fcitx/inputcontext.h>
#include <fcitx/instance.h>
#include <fcitx-utils/handlertable.h>

#include <cstddef>
#include <cstdlib>
#include <cstring>
#include <memory>
#include <string>
#include <sys/socket.h>
#include <sys/un.h>
#include <unistd.h>
#include <vector>

namespace {

constexpr char kSocketName[] = "/papapad-fcitx-focus.sock";

class PapapadFcitxBridge final : public fcitx::AddonInstance {
public:
    explicit PapapadFcitxBridge(fcitx::Instance *instance) : instance_(instance) {
        const char *runtime = std::getenv("XDG_RUNTIME_DIR");
        if (!runtime || !*runtime) {
            return;
        }
        const std::string path = std::string(runtime) + kSocketName;
        if (path.size() >= sizeof(address_.sun_path)) {
            return;
        }
        address_.sun_family = AF_UNIX;
        std::memcpy(address_.sun_path, path.c_str(), path.size() + 1);
        address_len_ = static_cast<socklen_t>(offsetof(sockaddr_un, sun_path) + path.size() + 1);
        socket_fd_ = ::socket(AF_UNIX, SOCK_DGRAM | SOCK_CLOEXEC, 0);
        if (socket_fd_ < 0) {
            return;
        }

        handlers_.emplace_back(instance_->watchEvent(
            fcitx::EventType::InputContextFocusIn, fcitx::EventWatcherPhase::Default,
            [this](fcitx::Event &) { notify(true); }));
        handlers_.emplace_back(instance_->watchEvent(
            fcitx::EventType::InputContextFocusOut, fcitx::EventWatcherPhase::Default,
            [this](fcitx::Event &) { notify(false); }));
    }

    ~PapapadFcitxBridge() override {
        if (socket_fd_ >= 0) {
            ::close(socket_fd_);
        }
    }

private:
    void notify(bool focused) {
        if (socket_fd_ < 0 || address_len_ == 0) {
            return;
        }
        const char message = focused ? '1' : '0';
        // 忽略 ENOENT / ECONNREFUSED：PaPaPad 没运行也无妨。
        (void)::sendto(socket_fd_, &message, 1, MSG_DONTWAIT | MSG_NOSIGNAL,
                       reinterpret_cast<const sockaddr *>(&address_), address_len_);
    }

    fcitx::Instance *instance_;
    int socket_fd_ = -1;
    sockaddr_un address_{};
    socklen_t address_len_ = 0;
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
