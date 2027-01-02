// Controlled Trader SDK fixture for read-only reconnect and execution history.
#include "ThostFtdcTraderApi.h"
#include "ThostFtdcMdApi.h"

#include <atomic>
#include <chrono>
#include <cmath>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <ctime>
#include <filesystem>
#include <fstream>
#include <iomanip>
#include <limits>
#include <locale>
#include <mutex>
#include <set>
#include <span>
#include <sstream>
#include <string>
#include <thread>
#include <sys/socket.h>
#include <sys/un.h>
#include <unistd.h>

namespace {
bool is_read_only_example() {
    const auto* scenario = std::getenv("CTP_FIXTURE_SEND_SCENARIO");
    return scenario && std::strcmp(scenario, "read-only-example") == 0;
}

const char* fixture_investor_id() {
    return is_read_only_example() && std::getenv("CTP_FIXTURE_DEFAULT_INVESTOR_ID")
        ? "fixture" : "investor";
}

const char* fixture_funds_id() {
    return is_read_only_example() && std::getenv("CTP_FIXTURE_DEFAULT_FUNDS_ID")
        ? "fixture" : "funds";
}

enum class RecoveryFault { None, NewOrder, PrivateTrade, PendingDetail };

struct OpeningTrade {
    const char* instrument;
    const char* order_id;
    const char* trade_id;
    char direction;
    double limit;
    double price;
};

constexpr OpeningTrade single_trade[] = {
    {"hc2701", "42", "73", THOST_FTDC_D_Sell, 3177, 3179},
};
constexpr OpeningTrade multiple_trades[] = {
    {"rb2701", "40", "70", THOST_FTDC_D_Buy, 3100, 3098},
    {"rb2701", "41", "71", THOST_FTDC_D_Buy, 3102, 3100},
    {"hc2701", "42", "73", THOST_FTDC_D_Sell, 3177, 3179},
    {"bu2701", "43", "74", THOST_FTDC_D_Buy, 4400, 4399},
};

// Record the SDK struct directly before handing it to the adapter.
void md_callback_witness(const CThostFtdcDepthMarketDataField& q, int generation, int sequence) {
    std::ostringstream row;
    row.imbue(std::locale::classic());
    row << std::setprecision(std::numeric_limits<double>::max_digits10)
        << "Fixture MD callback {\"generation\":" << generation << ",\"sequence\":" << sequence
        << ",\"wire\":{\"sdk_instrument_id\":" << std::quoted(q.InstrumentID)
        << ",\"exchange_id\":" << std::quoted(q.ExchangeID)
        << ",\"exchange_instrument_id\":" << std::quoted(q.ExchangeInstID)
        << ",\"trading_day\":" << std::quoted(q.TradingDay)
        << ",\"action_day\":" << std::quoted(q.ActionDay)
        << ",\"update_time\":" << std::quoted(q.UpdateTime)
        << ",\"update_millis\":" << q.UpdateMillisec
        << ",\"volume\":" << q.Volume;
    const auto number = [&](double value) {
        if (std::isfinite(value)) {
            row << value;
        } else {
            row << std::quoted(std::isnan(value) ? "NaN" : value < 0 ? "-Infinity" : "Infinity");
        }
    };
    const auto field = [&](const char* name, double value) {
        row << ',' << std::quoted(name) << ':';
        number(value);
    };
    field("last_price", q.LastPrice);
    field("prev_settlement_price", q.PreSettlementPrice);
    field("prev_close_price", q.PreClosePrice);
    field("prev_open_interest", q.PreOpenInterest);
    field("open_price", q.OpenPrice);
    field("highest_price", q.HighestPrice);
    field("lowest_price", q.LowestPrice);
    field("turnover", q.Turnover);
    field("open_interest", q.OpenInterest);
    field("close_price", q.ClosePrice);
    field("settlement_price", q.SettlementPrice);
    field("upper_limit_price", q.UpperLimitPrice);
    field("lower_limit_price", q.LowerLimitPrice);
    field("prev_delta", q.PreDelta);
    field("curr_delta", q.CurrDelta);
    field("average_price", q.AveragePrice);
    field("banding_upper_price", q.BandingUpperPrice);
    field("banding_lower_price", q.BandingLowerPrice);
    const auto side = [&](const char* name, const double (&prices)[5], const int (&sizes)[5]) {
        row << ',' << std::quoted(name) << ":[";
        for (int level = 0; level < 5; ++level) {
            if (level != 0) row << ',';
            row << "{\"price\":";
            number(prices[level]);
            row << ",\"volume\":" << sizes[level] << '}';
        }
        row << ']';
    };
    side("bids", {q.BidPrice1, q.BidPrice2, q.BidPrice3, q.BidPrice4, q.BidPrice5},
         {q.BidVolume1, q.BidVolume2, q.BidVolume3, q.BidVolume4, q.BidVolume5});
    side("asks", {q.AskPrice1, q.AskPrice2, q.AskPrice3, q.AskPrice4, q.AskPrice5},
         {q.AskVolume1, q.AskVolume2, q.AskVolume3, q.AskVolume4, q.AskVolume5});
    const auto before = std::chrono::duration_cast<std::chrono::nanoseconds>(
        std::chrono::system_clock::now().time_since_epoch()).count();
    row << "},\"before_callback_ns\":" << before << '}';
    std::puts(row.str().c_str());
    std::fflush(stdout);
}

class FixtureMd final : public CThostFtdcMdApi {
public:
    void RegisterSpi(CThostFtdcMdSpi* spi) override { spi_ = spi; }
    void RegisterFront(char* address) override {
        if (is_read_only_example()) {
            std::printf("Fixture MD registered %s\n", address);
            std::fflush(stdout);
        }
        if (const char* directory = std::getenv("CTP_FIXTURE_MD_HISTORY_DIR")) {
            history_dir_ = directory;
            std::ifstream frames(history_dir_ / "schedule");
            frames >> trading_day_ >> history_open_;
        }
        const char* silent = std::getenv("CTP_FIXTURE_MD_LOGIN_TIMEOUT_FRONT");
        suppress_login_ = silent != nullptr && std::strcmp(address, silent) == 0;
        const char* cut = std::getenv("CTP_FIXTURE_MD_CUT_FILE");
        if (cut) {
            recovery_file_ = cut;
            recovery_primary_ = std::strcmp(address, "tcp://127.0.0.1:1") == 0;
            if (const char* base = std::getenv("CTP_FIXTURE_MD_LIVE_BASE")) {
                live_base_ = std::stoll(base);
                recovery_stage_ = recovery_primary_
                    ? (std::filesystem::exists(recovery_file_ + ".second") ? 2 : 0) : 1;
                const std::time_t day = live_base_ + 8 * 3600;
                std::tm local{};
                gmtime_r(&day, &local);
                char date[9]{};
                std::strftime(date, sizeof(date), "%Y%m%d", &local);
                trading_day_ = date;
            }
        }
    }
    void RegisterNameServer(char*) override {}
    void RegisterFensUserInfo(CThostFtdcFensUserInfoField*) override {}
    const char* GetTradingDay() override { return trading_day_.c_str(); }
    int Join() override { return 0; }
    void Init() override {
        spi_->OnFrontConnected();
        worker_ = std::jthread([this](std::stop_token stop) {
            if (!history_dir_.empty()) {
                run_history_overlap(stop);
                return;
            }
            int updates = 0;
            int step = 0;
            while (!stop.stop_requested()) {
                if (!recovery_file_.empty()
                    && ((live_base_ == 0 && recovery_primary_ && step == 3
                         && std::filesystem::exists(recovery_file_))
                        || (live_base_ != 0 && recovery_stage_ == 0 && step == 4
                            && std::filesystem::exists(recovery_file_))
                        || (live_base_ != 0 && recovery_stage_ == 1 && step == 6
                            && std::filesystem::exists(recovery_file_ + ".second")))) {
                    spi_->OnFrontDisconnected(0x1001);
                    return;
                }
                {
                    std::lock_guard lock(subscription_);
                    for (const auto& instrument : instruments_) {
                        CThostFtdcDepthMarketDataField quote{};
                        std::strcpy(quote.InstrumentID, instrument.c_str());
                        std::strcpy(quote.ExchangeID, "SHFE");
                        std::strcpy(quote.TradingDay, "20261201");
                        std::strcpy(quote.ActionDay, "20261130");
                        if (live_base_ != 0) {
                            constexpr int volumes[][6] = {{0, 100, 105, 110}, {108, 130, 133, 138, 138, 140}, {150}};
                            constexpr int offsets[][6] = {{-1, 0, 1, 2}, {1, 3, 4, 5, 5, 63}, {125}};
                            constexpr int counts[] = {4, 6, 1};
                            if (step >= counts[recovery_stage_]) continue;
                            const auto source = live_base_ + offsets[recovery_stage_][step];
                            if (std::chrono::system_clock::now() < std::chrono::system_clock::time_point(std::chrono::seconds(source))) continue;
                            const std::time_t day = source + 8 * 3600;
                            std::tm local{};
                            gmtime_r(&day, &local);
                            std::strcpy(quote.TradingDay, trading_day_.c_str());
                            std::strcpy(quote.ActionDay, trading_day_.c_str());
                            std::strftime(quote.UpdateTime, sizeof(quote.UpdateTime), "%H:%M:%S", &local);
                            quote.Volume = volumes[recovery_stage_][step++];
                            quote.LastPrice = 3100;
                            quote.Turnover = quote.Volume * 31000.0;
                        } else if (!recovery_file_.empty()) {
                            constexpr int primary_volumes[] = {100, 105, 110};
                            constexpr int backup_volumes[] = {108, 130, 133, 138, 138};
                            constexpr const char* primary_times[] = {"21:01:00", "21:01:01", "21:01:02"};
                            constexpr const char* backup_times[] = {"21:01:01", "21:01:03", "21:01:04", "21:01:05", "21:01:05"};
                            const int count = recovery_primary_ ? 3 : 5;
                            if (step >= count) continue;
                            quote.Volume = recovery_primary_ ? primary_volumes[step] : backup_volumes[step];
                            std::strcpy(quote.UpdateTime, recovery_primary_ ? primary_times[step] : backup_times[step]);
                            quote.LastPrice = 3100;
                            quote.Turnover = quote.Volume * 31000.0;
                            ++step;
                        } else {
                            std::strcpy(quote.UpdateTime, "21:01:00");
                            quote.UpdateMillisec = updates++ % 1000;
                        }
                        quote.BidPrice1 = 3100;
                        quote.AskPrice1 = 3101;
                        quote.BidVolume1 = live_base_ != 0 ? quote.Volume + 1 : recovery_file_.empty() ? 2 : quote.Volume;
                        quote.AskVolume1 = 3;
                        if (!recovery_file_.empty()) {
                            const int generation = live_base_ != 0 ? recovery_stage_ : recovery_primary_ ? 0 : 1;
                            if (generation == 1) quote.ExchangeID[0] = '\0';
                            if (quote.Volume == 108) quote.UpdateMillisec = 125;
                            std::strcpy(quote.ExchangeInstID, "rb2701 ");
                            quote.PreSettlementPrice = 3080;
                            quote.PreClosePrice = 3081;
                            quote.PreOpenInterest = 2082;
                            quote.OpenPrice = 3083;
                            quote.HighestPrice = 3114;
                            quote.LowestPrice = 3075;
                            quote.OpenInterest = quote.Volume + 2086;
                            quote.ClosePrice = std::numeric_limits<double>::max();
                            quote.SettlementPrice = std::numeric_limits<double>::quiet_NaN();
                            quote.UpperLimitPrice = 3307;
                            quote.LowerLimitPrice = 2908;
                            quote.PreDelta = std::numeric_limits<double>::infinity();
                            quote.CurrDelta = -std::numeric_limits<double>::infinity();
                            quote.AveragePrice = 3091.125;
                            quote.BandingUpperPrice = 3152;
                            quote.BandingLowerPrice = 3053;
                            quote.BidPrice2 = 3099; quote.BidVolume2 = 12;
                            quote.BidPrice3 = 3098; quote.BidVolume3 = 13;
                            quote.BidPrice4 = 3097; quote.BidVolume4 = 14;
                            quote.BidPrice5 = 3096; quote.BidVolume5 = 15;
                            quote.AskPrice2 = 3102; quote.AskVolume2 = 22;
                            quote.AskPrice3 = 3103; quote.AskVolume3 = 23;
                            quote.AskPrice4 = 3104; quote.AskVolume4 = 24;
                            quote.AskPrice5 = 3105; quote.AskVolume5 = 25;
                            md_callback_witness(quote, generation, step);
                        }
                        spi_->OnRtnDepthMarketData(&quote);
                    }
                }
                std::this_thread::sleep_for(std::chrono::milliseconds(100));
            }
        });
    }
    void Release() override {
        worker_.request_stop();
        worker_.join();
        if (suppress_login_) {
            std::puts("Fixture MD silent session released");
            std::fflush(stdout);
        }
        delete this;
    }
    int ReqUserLogin(CThostFtdcReqUserLoginField* request, int id) override {
        if (is_read_only_example() && std::strcmp(request->Password, "local-fixture-password") != 0) return -1;
        if (suppress_login_) {
            std::puts("Fixture MD login request accepted without reply");
            std::fflush(stdout);
            return 0;
        }
        CThostFtdcRspUserLoginField login{};
        std::strcpy(login.BrokerID, "0000");
        std::strcpy(login.UserID, "fixture");
        std::strcpy(login.TradingDay, trading_day_.c_str());
        spi_->OnRspUserLogin(&login, nullptr, id, true);
        return 0;
    }
    int SubscribeMarketData(char* instruments[], int count) override {
        if (count != 1) return -1;
        std::lock_guard lock(subscription_);
        instruments_.insert(instruments[0]);
        CThostFtdcSpecificInstrumentField response{};
        std::strcpy(response.InstrumentID, instruments[0]);
        spi_->OnRspSubMarketData(&response, nullptr, 0, true);
        return 0;
    }
    int UnSubscribeMarketData(char* instruments[], int count) override {
        if (count != 1) return -1;
        std::lock_guard lock(subscription_);
        instruments_.erase(instruments[0]);
        CThostFtdcSpecificInstrumentField response{};
        std::strcpy(response.InstrumentID, instruments[0]);
        spi_->OnRspUnSubMarketData(&response, nullptr, 0, true);
        return 0;
    }
    int SubscribeForQuoteRsp(char*[], int) override { return -1; }
    int UnSubscribeForQuoteRsp(char*[], int) override { return -1; }
    int ReqUserLogout(CThostFtdcUserLogoutField*, int) override { return -1; }
    int ReqQryMulticastInstrument(CThostFtdcQryMulticastInstrumentField*, int) override { return -1; }

private:
    void run_history_overlap(std::stop_token stop) {
        for (int step = 0; step < 3 && !stop.stop_requested();) {
            const auto second = step == 0 ? history_open_ - 1 : history_open_;
            const auto source = std::chrono::seconds(second) + std::chrono::milliseconds(100 * step);
            if (std::chrono::system_clock::now().time_since_epoch() < source ||
                (step != 0 && !std::filesystem::exists(history_dir_ / "requests"))) {
                std::this_thread::sleep_for(std::chrono::milliseconds(5));
                continue;
            }
            {
                std::lock_guard lock(subscription_);
                if (instruments_.contains("rb2701") && instruments_.contains("hc2701")) {
                    for (const auto* symbol : {"rb2701", "hc2701"}) {
                        CThostFtdcDepthMarketDataField row{};
                        std::strcpy(row.InstrumentID, symbol);
                        std::strcpy(row.ExchangeID, "SHFE");
                        std::strcpy(row.TradingDay, trading_day_.c_str());
                        std::strcpy(row.ActionDay, trading_day_.c_str());
                        const std::time_t civil = second + 8 * 3600;
                        std::tm clock{};
                        gmtime_r(&civil, &clock);
                        std::strftime(row.UpdateTime, sizeof(row.UpdateTime), "%H:%M:%S", &clock);
                        const bool hot_coil = std::strcmp(symbol, "hc2701") == 0;
                        row.UpdateMillisec = step * 100;
                        row.LastPrice = hot_coil ? 3200 : 3100;
                        row.Volume = (hot_coil ? 2 : 1) * step;
                        row.OpenInterest = (hot_coil ? 2000 : 1000) + step;
                        row.Turnover = row.Volume * row.LastPrice * 10;
                        spi_->OnRtnDepthMarketData(&row);
                    }
                    ++step;
                    continue;
                }
            }
            std::this_thread::sleep_for(std::chrono::milliseconds(5));
        }
        if (stop.stop_requested()) return;
        // Acknowledge only after both instruments' second burst has passed
        // through OnRtnDepthMarketData while the actor's requests are pending.
        const auto path = (history_dir_ / "callbacks.sock").string();
        sockaddr_un address{};
        address.sun_family = AF_UNIX;
        if (path.size() >= sizeof(address.sun_path)) return;
        std::memcpy(address.sun_path, path.c_str(), path.size() + 1);
        const int socket_fd = socket(AF_UNIX, SOCK_DGRAM, 0);
        if (socket_fd < 0) return;
        const auto sent = sendto(socket_fd, "4", 1, 0, reinterpret_cast<sockaddr*>(&address), sizeof(address));
        close(socket_fd);
        if (sent == 1) {
            std::puts("Fixture MD delivered four callbacks during pending history requests");
            std::fflush(stdout);
        }
    }

    bool suppress_login_ = false;
    bool recovery_primary_ = false;
    std::string recovery_file_;
    std::string trading_day_ = "20261201";
    long long live_base_ = 0;
    std::filesystem::path history_dir_;
    long long history_open_ = 0;
    int recovery_stage_ = 0;
    CThostFtdcMdSpi* spi_ = nullptr;
    std::mutex subscription_;
    std::set<std::string> instruments_;
    std::jthread worker_;
};

class FixtureTrader final : public CThostFtdcTraderApi {
public:
    void RegisterSpi(CThostFtdcTraderSpi* spi) override { spi_ = spi; }
    void RegisterFront(char* address) override {
        if (is_read_only_example()) {
            std::printf("Fixture Trader registered %s\n", address);
            std::fflush(stdout);
        }
    }
    void Init() override {
        const char* marker = std::getenv("CTP_FIXTURE_RECOVERY_FAULT_FILE");
        const char* fault = std::getenv("CTP_FIXTURE_RECOVERY_FAULT");
        if (marker && fault && std::filesystem::exists(marker)) {
            if (std::strcmp(fault, "new-order") == 0) recovery_fault_ = RecoveryFault::NewOrder;
            if (std::strcmp(fault, "private-trade") == 0) recovery_fault_ = RecoveryFault::PrivateTrade;
            if (std::strcmp(fault, "stop-during-recovery") == 0) recovery_fault_ = RecoveryFault::PendingDetail;
        }
        worker_ = std::jthread([this](std::stop_token stop) {
            spi_->OnFrontConnected();
            const char* trigger = std::getenv("CTP_FIXTURE_DISCONNECT_FILE");
            const char* private_trigger = std::getenv("CTP_FIXTURE_PRIVATE_FILE");
            const bool command_replies = std::getenv("CTP_FIXTURE_COMMAND_REPLIES") != nullptr;
            const char* order_trigger = std::getenv("CTP_FIXTURE_PRIVATE_ORDER_FILE");
            const char* cancel_trigger = std::getenv("CTP_FIXTURE_PRIVATE_CANCEL_FILE");
            const char* query_cancel_trigger = std::getenv("CTP_FIXTURE_QUERY_CANCEL_NOTICE");
            const char* trade_trigger = std::getenv("CTP_FIXTURE_PRIVATE_TRADE_FILE");
            const char* send_scenario = std::getenv("CTP_FIXTURE_SEND_SCENARIO");
            const bool mixed_fill = send_scenario && std::strcmp(send_scenario, "private-worker-fill") == 0;
            const bool multi_order = send_scenario && std::strcmp(send_scenario, "private-worker-multi-order") == 0;
            bool opening_sent = public_mass();
            while (!stop.stop_requested()) {
                std::error_code error;
                if (trade_trigger && std::filesystem::remove(trade_trigger, error)) {
                    if (recovered_close_fill()) {
                        // The strategy signals only after Core owns the recovered working
                        // order and its reserved lot. No current-session native command.
                        auto trade = recovered_close_trade();
                        auto order = recovered_close_order(true);
                        recovered_close_filled_.store(true);
                        auto opening = recovered_trade_row();
                        spi_->OnRtnTrade(&opening);
                        spi_->OnRtnTrade(&trade);
                        spi_->OnRtnTrade(&trade);
                        spi_->OnRtnOrder(&order);
                        std::puts("Fixture Trader recovered close filled with duplicate and covered history");
                        std::fflush(stdout);
                    } else if (public_mass() || (send_scenario && std::strcmp(send_scenario, "public-rates") == 0)) {
                        auto trade = private_trade_row();
                        auto order = private_order_row(false, false, "27", "   123");
                        if (opening_sent) {
                            order = private_order_row(false, false, "28", "   124");
                            std::strcpy(trade.OrderRef, "28");
                            std::strcpy(trade.OrderSysID, "   124");
                            std::strcpy(trade.TradeID, "74");
                            order.Direction = trade.Direction = THOST_FTDC_D_Sell;
                            order.CombOffsetFlag[0] = trade.OffsetFlag = generic_fee_close()
                                ? THOST_FTDC_OF_Close : THOST_FTDC_OF_CloseToday;
                        }
                        opening_sent = true;
                        stamp_current(order, trade);
                        if (public_mass()) {
                            spi_->OnRtnTrade(&queried_open_);
                            if (std::getenv("CTP_FIXTURE_CANCELED_RECOVERY")) {
                                std::puts("Fixture Trader replayed the recovered opening trade");
                                std::fflush(stdout);
                            }
                        }
                        spi_->OnRtnOrder(&order);
                        spi_->OnRtnTrade(&trade);
                        spi_->OnRtnTrade(&trade);
                    } else {
                        emit_private_trade();
                    }
                }
                if (order_trigger && std::filesystem::remove(order_trigger, error)) {
                    emit_private_order(false, mixed_fill || multi_order);
                    if (multi_order) emit_private_order(false, false, "28", "   124");
                }
                if (cancel_trigger && std::filesystem::remove(cancel_trigger, error)) {
                    emit_private_order(true);
                }
                if (query_cancel_trigger && std::filesystem::remove(query_cancel_trigger, error)) {
                    emit_query_cancel_notice();
                }
                if (private_trigger && std::filesystem::remove(private_trigger, error)) {
                    if (command_replies) {
                        // Unsolicited command replies are intentionally not
                        // associated with an admitted order; verify the actual
                        // SPI ABI and fail-closed consumer, never send an order.
                        std::puts("Fixture Trader live command replies");
                        std::fflush(stdout);
                        CThostFtdcInputOrderField insert{};
                        std::strcpy(insert.OrderRef, "99");
                        insert.RequestID = 71;
                        CThostFtdcRspInfoField error_info{};
                        error_info.ErrorID = 31;
                        spi_->OnRspOrderInsert(&insert, nullptr, 81, true);
                        spi_->OnErrRtnOrderInsert(&insert, &error_info);
                        CThostFtdcInputOrderActionField action{};
                        std::strcpy(action.OrderRef, "99");
                        action.RequestID = 72;
                        action.OrderActionRef = 3;
                        spi_->OnRspOrderAction(&action, nullptr, 82, true);
                        CThostFtdcOrderActionField action_error{};
                        std::strcpy(action_error.OrderRef, "99");
                        action_error.RequestID = 72;
                        action_error.OrderActionRef = 3;
                        spi_->OnErrRtnOrderAction(&action_error, &error_info);
                    } else {
                        // Replay one previously queried native economic fact
                        // while the Trader front remains connected.
                        auto row = trade_row(single_trade[0]);
                        std::puts("Fixture Trader live private trade");
                        std::fflush(stdout);
                        spi_->OnRtnTrade(&row);
                    }
                }
                if (const auto pending = std::getenv("CTP_FIXTURE_RUNTIME_ORDER_FILE")) {
                    if (std::getenv("CTP_FIXTURE_RECEIPT_FILL")
                            && receipt_ready_.load() && !receipt_filled_.load()) {
                        if (std::filesystem::remove(pending, error)) {
                            receipt_filled_.store(true);
                            // The caller has already collected the accepted
                            // order receipt. Deliver a newer real fill, its
                            // duplicate, then the terminal private order.
                            spi_->OnRtnTrade(&receipt_trade_);
                            spi_->OnRtnTrade(&receipt_trade_);
                            auto filled = receipt_order_;
                            filled.OrderStatus = THOST_FTDC_OST_AllTraded;
                            filled.VolumeTraded = 1;
                            filled.VolumeTotal = 0;
                            spi_->OnRtnOrder(&filled);
                            std::puts("Fixture Trader private fill, duplicate and terminal after collection");
                            std::fflush(stdout);
                        }
                    }
                    if (const int id = runtime_pending_request_.load()) {
                        const auto finish = std::string(pending) + ".finish";
                        if (std::filesystem::remove(finish, error)) {
                            runtime_pending_request_.store(0);
                            runtime_completed_request_.store(id);
                            std::printf("Fixture Trader completed abandoned native request %d\n", id);
                            std::fflush(stdout);
                            spi_->OnRspQryOrder(nullptr, nullptr, id, true);
                        }
                    }
                }
                if (trigger && std::filesystem::remove(trigger, error)) {
                    disconnected_ = true;
                    spi_->OnFrontDisconnected(4097);
                    return;
                }
                std::this_thread::sleep_for(std::chrono::milliseconds(10));
            }
        });
    }
    void Release() override {
        worker_.request_stop();
        worker_.join();
        if (disconnected_) {
            CThostFtdcInvestorPositionField position{};
            position.Position = 1;
            CThostFtdcTradeField trade{};
            spi_->OnRspQryInvestorPosition(&position, nullptr, 4, true);
            spi_->OnRtnTrade(&trade);
            std::puts("Fixture Trader emitted late callbacks");
        }
        std::puts("Fixture Trader released");
        std::fflush(stdout);
        delete this;
    }
    int ReqAuthenticate(CThostFtdcReqAuthenticateField* request, int id) override {
        if (is_read_only_example() && std::strcmp(request->AuthCode, "fixture-auth") != 0) return -1;
        authenticated_ = true;
        CThostFtdcRspAuthenticateField response{};
        std::strcpy(response.BrokerID, "0000");
        std::strcpy(response.UserID, "fixture");
        std::strcpy(response.AppID, "fixture");
        spi_->OnRspAuthenticate(&response, nullptr, id, true);
        std::puts("Fixture Trader authenticated");
        std::fflush(stdout);
        return 0;
    }
    int ReqUserLogin(CThostFtdcReqUserLoginField* request, int id) override {
        if (is_read_only_example() && std::strcmp(request->Password, "local-fixture-password") != 0) return -1;
        if (!authenticated_) return -1;
        CThostFtdcRspUserLoginField response{};
        std::strcpy(response.BrokerID, "0000");
        std::strcpy(response.UserID, "fixture");
        const char* day = std::getenv("CTP_FIXTURE_LOGIN_DAY");
        std::snprintf(response.TradingDay, sizeof(response.TradingDay), "%s", day ? day : ((new_day_recovery() || lifecycle_next_day()) ? "20261202" : "20261201"));
        if (std::getenv("CTP_FIXTURE_SEND_SCENARIO")) {
            response.FrontID = 7;
            const std::string scenario = std::getenv("CTP_FIXTURE_SEND_SCENARIO");
            response.SessionID = new_day_recovery() || scenario == "r3-unconfirmed" || scenario == "r3-unconfirmed-ambiguous" ? -44 : -42;
            std::strcpy(response.MaxOrderRef, "100");
        }
        spi_->OnRspUserLogin(&response, nullptr, id, true);
        return 0;
    }
    int ReqQryInstrument(CThostFtdcQryInstrumentField* request, int id) override {
        CThostFtdcInstrumentField instrument{};
        std::strcpy(instrument.InstrumentID, request->InstrumentID);
        std::puts("Fixture Trader entered ReqQryInstrument");
        std::fflush(stdout);
        if (public_mass() && (std::strcmp(request->ExchangeID, fee_market()) != 0 ||
            std::strcmp(request->InstrumentID, fee_symbol()) != 0)) return -1;
        std::snprintf(instrument.ExchangeID, sizeof(instrument.ExchangeID), "%s", fee_market());
        std::memcpy(instrument.ProductID, request->InstrumentID, 2);
        instrument.DeliveryYear = 2027;
        instrument.DeliveryMonth = 1;
        std::strcpy(instrument.OpenDate, "20260102");
        std::strcpy(instrument.ExpireDate, "20270115");
        instrument.ProductClass = THOST_FTDC_PC_Futures;
        instrument.VolumeMultiple = 10;
        instrument.PriceTick = 1.0;
        spi_->OnRspQryInstrument(&instrument, nullptr, id, true);
        return 0;
    }
    int ReqQryTradingAccount(CThostFtdcQryTradingAccountField* request, int id) override {
        if (std::strcmp(request->BrokerID, "0000") != 0 ||
            std::strcmp(request->InvestorID, fixture_investor_id()) != 0 ||
            std::strcmp(request->AccountID, fixture_funds_id()) != 0) return -1;
        CThostFtdcTradingAccountField account{};
        std::strcpy(account.BrokerID, "0000");
        std::strcpy(account.AccountID, fixture_funds_id());
        const char* day = std::getenv("CTP_FIXTURE_LOGIN_DAY");
        std::snprintf(account.TradingDay, sizeof(account.TradingDay), "%s", day ? day : ((new_day_recovery() || lifecycle_next_day()) ? "20261202" : "20261201"));
        std::strcpy(account.CurrencyID, "CNY");
        account.Balance = lifecycle_reopened() ? 1000001.0 : 1000000.0;
        const char* idle_account = std::getenv("CTP_FIXTURE_IDLE_ACCOUNT_FILE");
        if (idle_account && std::filesystem::exists(idle_account)) {
            account.Balance = 1000002.0;
        }
        account.Available = account.Balance;
        const char* scenario = std::getenv("CTP_FIXTURE_SEND_SCENARIO");
        // Distinct reported account observation is a deterministic witness
        // that the ambiguous action actually reached this native handle.
        // It is not an order outcome or a cancellation acknowledgement.
        if (scenario && std::strcmp(scenario, "cancel-unknown") == 0 && canceled_) {
            account.Balance = 1000001.0;
            account.Available = account.Balance;
            std::puts("Fixture Trader account observed after ambiguous action");
            std::fflush(stdout);
        }
        if (scenario && (std::strcmp(scenario, "r1-fill") == 0 || std::strcmp(scenario, "r3-seed") == 0 || covered_recovery() || rollover_recovery()) && close_count_ > 0) {
            const char* mode = std::getenv("CTP_FIXTURE_FEE_MODE");
            const bool rates = mode && (std::strcmp(mode, "rates") == 0);
            // Independent, explicit broker report oracle, in CNY cents.
            const bool settlement_cents = mode && (std::strcmp(mode, "settlement-cents") == 0
                || std::strcmp(mode, "settlement-rates") == 0);
            const bool closed = close_count_ == 2 || (recovered_close_fill() && recovered_close_filled_.load());
            account.Commission = !closed ? (settlement_cents ? 3.11 : rates ? 3.10 : 2.0)
                : ((rates || settlement_cents) ? 6.25 : 5.0);
            account.Balance = 1000000.0 - account.Commission;
            if (rollover_recovery()) {
                // Prior opening fee is already reflected in pre-balance.
                account.PreBalance = 999998.0;
                account.Commission = close_count_ == 1 ? 0.0 : 3.0;
                account.Balance = account.PreBalance - account.Commission;
            }
            account.CurrMargin = !closed ? 3100.0 : 0.0;
            account.Available = account.Balance - account.CurrMargin;
            if (closed) {
                std::puts("Fixture Trader final funds report");
                std::fflush(stdout);
            } else if (std::strcmp(scenario, "r3-seed") == 0) {
                std::puts("Fixture Trader seed funds report");
                std::fflush(stdout);
            }
        }
        spi_->OnRspQryTradingAccount(&account, nullptr, id, true);
        return 0;
    }
    int ReqQryBrokerTradingParams(CThostFtdcQryBrokerTradingParamsField* request, int id) override {
        // The on-demand case must not depend on unrelated rate requests.
        const char* mode = std::getenv("CTP_FIXTURE_FEE_MODE");
        if (mode && (std::strcmp(mode, "rates") == 0
            || std::strcmp(mode, "settlement-rates") == 0)) {
            std::puts("ERROR: on-demand commission entered broker params query");
            std::fflush(stdout);
            return -1;
        }
        if (std::strcmp(request->BrokerID, "0000") != 0 ||
            std::strcmp(request->InvestorID, "investor") != 0 ||
            std::strcmp(request->AccountID, "funds") != 0 ||
            std::strcmp(request->CurrencyID, "CNY") != 0) return -1;
        CThostFtdcBrokerTradingParamsField row{};
        std::strcpy(row.BrokerID, "0000");
        std::strcpy(row.InvestorID, "investor");
        std::strcpy(row.AccountID, "funds");
        std::strcpy(row.CurrencyID, "RMB");
        row.MarginPriceType = THOST_FTDC_MPT_OpenPrice;
        row.Algorithm = THOST_FTDC_AG_OnlyLost;
        std::printf("Fixture Trader rate query broker params completed\n");
        std::fflush(stdout);
        spi_->OnRspQryBrokerTradingParams(&row, nullptr, id, true);
        return 0;
    }
    int ReqQryInstrumentMarginRate(CThostFtdcQryInstrumentMarginRateField* request, int id) override {
        // The on-demand case must not depend on unrelated rate requests.
        const char* mode = std::getenv("CTP_FIXTURE_FEE_MODE");
        if (mode && (std::strcmp(mode, "rates") == 0
            || std::strcmp(mode, "settlement-rates") == 0)) {
            std::puts("ERROR: on-demand commission entered margin query");
            std::fflush(stdout);
            return -1;
        }
        if (std::strcmp(request->BrokerID, "0000") != 0 ||
            std::strcmp(request->InvestorID, "investor") != 0 ||
            std::strcmp(request->ExchangeID, fee_market()) != 0 ||
            request->HedgeFlag != THOST_FTDC_HF_Speculation) return -1;
        CThostFtdcInstrumentMarginRateField row{};
        std::strcpy(row.BrokerID, "0000");
        std::strcpy(row.InvestorID, "investor");
        std::strcpy(row.InstrumentID, request->InstrumentID);
        row.InvestorRange = THOST_FTDC_IR_Single;
        row.HedgeFlag = THOST_FTDC_HF_Speculation;
        row.LongMarginRatioByMoney = 0.16;
        row.LongMarginRatioByVolume = 0;
        row.ShortMarginRatioByMoney = 0.07;
        row.ShortMarginRatioByVolume = __DBL_MAX__;
        std::printf("Fixture Trader rate query margin completed\n");
        std::fflush(stdout);
        spi_->OnRspQryInstrumentMarginRate(&row, nullptr, id, false);
        spi_->OnRspQryInstrumentMarginRate(nullptr, nullptr, id, true);
        return 0;
    }
    int ReqQryInstrumentCommissionRate(CThostFtdcQryInstrumentCommissionRateField* request, int id) override {
        const char* mode = std::getenv("CTP_FIXTURE_FEE_MODE");
        std::puts("Fixture Trader entered ReqQryInstrumentCommissionRate");
        std::fflush(stdout);
        if (std::strcmp(request->BrokerID, "0000") != 0 ||
            std::strcmp(request->InvestorID, "investor") != 0 ||
            std::strcmp(request->ExchangeID, fee_market()) != 0 ||
            (mode && (std::strcmp(request->InstrumentID, fee_symbol()) != 0 ||
                request->InvestUnitID[0] != '\0'))) return -1;
        const char* scenario = std::getenv("CTP_FIXTURE_SEND_SCENARIO");
        if (scenario && (std::strcmp(scenario, "commission-empty") == 0
            || std::strcmp(scenario, "commission-bootstrap-empty") == 0)) {
            std::puts("Fixture Trader commission query completed empty");
            std::fflush(stdout);
            spi_->OnRspQryInstrumentCommissionRate(nullptr, nullptr, id, true);
            return 0;
        }
        CThostFtdcInstrumentCommissionRateField row{};
        std::strcpy(row.BrokerID, "0000");
        std::snprintf(row.ExchangeID, sizeof(row.ExchangeID), "%s", fee_market());
        std::strcpy(row.InstrumentID, request->InstrumentID);
        const bool wrong_scope = std::getenv("CTP_FIXTURE_WRONG_RATE_SCOPE") != nullptr;
        if (wrong_scope) std::strcpy(row.InvestorID, "other");
        row.InvestorRange = wrong_scope ? THOST_FTDC_IR_Single : THOST_FTDC_IR_All;
        row.BizType = THOST_FTDC_BZTP_Future;
        row.OpenRatioByMoney = 0.0001;
        row.CloseRatioByMoney = 0.0001;
        row.CloseTodayRatioByMoney = 0.000101;
        if (mode && std::strcmp(mode, "settlement-rates") == 0) {
            // Original 6.7.13 returned an empty BizType for an exact futures query.
            row.BizType = '\0';
            // Synthetic rates, independent expected fees in tests:
            // 3100 * 10 * 0.0001002 = 3.1062 -> 3.11;
            // 3100 * 10 * 0.0001012 = 3.1372 -> 3.14.
            row.OpenRatioByMoney = std::getenv("CTP_FIXTURE_REPLAY_TIME") ? 0.0002 : 0.0001002;
            row.CloseTodayRatioByMoney = 0.0001012;
            // Synthetic equal per-lot fees at 3100 x 10, using different bases.
            if (std::strcmp(fee_market(), "GFEX") == 0) row.CloseRatioByVolume = 0.0372;
            else if (generic_fee_close()) row.CloseRatioByMoney = row.CloseTodayRatioByMoney;
        } else if (mode) {
            row.OpenRatioByVolume = 0.005;
            row.CloseTodayRatioByVolume = 0.010;
        }
        std::printf("Fixture Trader rate query commission completed\n");
        std::fflush(stdout);
        spi_->OnRspQryInstrumentCommissionRate(&row, nullptr, id, true);
        commission_receipt_second_.store(wall_second());
        return 0;
    }
    int ReqQryInvestorPosition(CThostFtdcQryInvestorPositionField* request, int id) override {
        if (std::getenv("CTP_FIXTURE_RUNTIME_ORDER_FILE")) {
            if (runtime_initial_position_seen_ || !runtime_initial_order_seen_) {
                std::puts("ERROR: unexpected runtime position query");
                std::fflush(stdout);
                return -98;
            }
            if (std::strcmp(request->BrokerID, "0000") != 0 ||
                std::strcmp(request->InvestorID, "investor") != 0) return -1;
            runtime_initial_position_seen_ = true;
            std::puts("Fixture Trader initial position coverage completed");
            std::fflush(stdout);
            spi_->OnRspQryInvestorPosition(nullptr, nullptr, id, true);
            return 0;
        }
        if (std::getenv("CTP_FIXTURE_PENDING_ORDER_FILE")) {
            std::puts("ERROR: startup abort advanced beyond incomplete order query");
            std::fflush(stdout);
            return -98;
        }
        if (std::strcmp(request->BrokerID, "0000") != 0 ||
            std::strcmp(request->InvestorID, fixture_investor_id()) != 0) return -1;
        ++position_queries_;
        if (const auto* phase = std::getenv("CTP_FIXTURE_DATED_INVENTORY")) {
            // Independent, synthetic day cuts supplied as original CTP rows.
            // They exercise the Adapter's native projection, not a settlement simulator.
            const bool before = std::strcmp(phase, "before") == 0;
            const bool after = std::strcmp(phase, "after") == 0;
            if (!before && !after) return -98;
            const auto* day = before ? "20261201" : "20261202";
            const auto dated = [&](const char* instrument, char side, bool today, int quantity, int frozen) {
                CThostFtdcInvestorPositionField row{};
                std::strcpy(row.BrokerID, "0000");
                std::strcpy(row.InvestorID, "investor");
                std::strcpy(row.InstrumentID, instrument);
                std::strcpy(row.ExchangeID, "SHFE");
                std::strcpy(row.TradingDay, day);
                row.HedgeFlag = THOST_FTDC_HF_Speculation;
                row.PosiDirection = side;
                row.PositionDate = today ? THOST_FTDC_PSD_Today : THOST_FTDC_PSD_History;
                row.Position = quantity;
                row.TodayPosition = today ? quantity : 0;
                if (side == THOST_FTDC_PD_Long) row.ShortFrozen = frozen;
                else row.LongFrozen = frozen;
                spi_->OnRspQryInvestorPosition(&row, nullptr, id, false);
            };
            if (before) {
                dated("rb2901", THOST_FTDC_PD_Long, true, 2, 0);
                dated("hc2701", THOST_FTDC_PD_Short, true, 2, 0);
            } else {
                // Preserve all sixteen date × direction presence combinations
                // from the retired LocalCTP close-bucket experiment. Use separate
                // contract IDs so a single complete query carries all cases.
                for (unsigned mask = 0; mask < 16; ++mask) {
                    char symbol[16]{};
                    std::snprintf(symbol, sizeof(symbol), "rb%02u%02u", 27 + mask / 12, 1 + mask % 12);
                    for (unsigned bucket = 0; bucket < 4; ++bucket) {
                        if (mask & (1u << bucket))
                            dated(symbol, bucket % 2 == 0 ? THOST_FTDC_PD_Long : THOST_FTDC_PD_Short,
                                bucket >= 2, bucket < 2 ? 2 : 1, 0);
                    }
                    if (mask == 0) dated(symbol, THOST_FTDC_PD_Long, true, 0, 0);
                }
                // Same two contracts across the day boundary, with new today
                // quantities and independent current-day working commitments.
                dated("rb2901", THOST_FTDC_PD_Long, false, 2, 1);
                dated("rb2901", THOST_FTDC_PD_Long, true, 1, 0);
                dated("hc2701", THOST_FTDC_PD_Short, false, 2, 0);
                dated("hc2701", THOST_FTDC_PD_Short, true, 1, 1);
            }
            std::printf("Fixture Trader dated inventory %s\n", phase);
            std::fflush(stdout);
            spi_->OnRspQryInvestorPosition(nullptr, nullptr, id, true);
            return 0;
        }
        const auto runtime_recovery = std::getenv("CTP_FIXTURE_RUNTIME_CANCELED_FILL");
        const bool zero_recovery = runtime_recovery && std::strcmp(runtime_recovery, "periodic-zero") == 0;
        const bool gross_recovery = zero_recovery ||
            (runtime_recovery && std::strcmp(runtime_recovery, "periodic-gross") == 0);
        const bool periodic_recovery = gross_recovery ||
            (runtime_recovery && std::strcmp(runtime_recovery, "periodic") == 0);
        if (periodic_recovery && position_queries_ == 2) {
            auto order = private_order_row(false, true, "27", "   123");
            queried_open_ = private_trade_row();
            stamp_current(order, queried_open_);
            std::puts("Fixture Trader exposed the periodic position discrepancy");
            std::fflush(stdout);
        }
        const auto opened = zero_recovery ? std::getenv("CTP_FIXTURE_PERIODIC_OPENED") : nullptr;
        if (opened && std::filesystem::exists(opened) && periodic_close_trade_.TradeID[0] == '\0') {
            auto order = private_order_row(false, true, "29", "   125");
            periodic_close_trade_ = private_trade_row();
            std::strcpy(periodic_close_trade_.OrderRef, "29");
            std::strcpy(periodic_close_trade_.OrderSysID, "   125");
            std::strcpy(periodic_close_trade_.TradeID, "75");
            periodic_close_trade_.Direction = THOST_FTDC_D_Sell;
            periodic_close_trade_.OffsetFlag = THOST_FTDC_OF_CloseToday;
            stamp_current(order, periodic_close_trade_);
            std::puts("Fixture Trader reported explicit zero for both directions");
            std::fflush(stdout);
        }
        if (physical_refresh()) {
            std::puts(position_queries_ == 1
                ? "Fixture Trader initial physical freeze mismatch"
                : "Fixture Trader independently refreshed physical freeze");
            std::fflush(stdout);
        }
        const auto emit = [&](const char* instrument, char direction, int quantity, const char* exchange = nullptr) {
            CThostFtdcInvestorPositionField row{};
            std::strcpy(row.BrokerID, "0000");
            std::strcpy(row.InvestorID, "investor");
            std::snprintf(row.InstrumentID, sizeof(row.InstrumentID), "%s", instrument);
            std::snprintf(row.ExchangeID, sizeof(row.ExchangeID), "%s", exchange ? exchange : fee_market());
            std::strcpy(row.TradingDay, (public_mass() || periodic_recovery)
                ? queried_open_.TradingDay : (overnight() ? "20261202" : "20261201"));
            row.HedgeFlag = THOST_FTDC_HF_Speculation;
            row.PosiDirection = direction;
            row.PositionDate = overnight() ? THOST_FTDC_PSD_History : THOST_FTDC_PSD_Today;
            row.Position = quantity;
            row.TodayPosition = overnight() ? 0 : quantity;
            if ((close_working_recovery() && !canceled_) || (physical_refresh() && position_queries_ == 1)) row.ShortFrozen = 1;
            spi_->OnRspQryInvestorPosition(&row, nullptr, id, false);
        };
        if (const auto* scenario = std::getenv("CTP_FIXTURE_SEND_SCENARIO");
            scenario && std::strncmp(scenario, "e9-external-close-", 18) == 0) {
            const bool filled = !std::strcmp(scenario, "e9-external-close-filled")
                || !std::strcmp(scenario, "e9-external-close-unclaimed")
                || !std::strcmp(scenario, "e9-external-close-over")
                || !std::strcmp(scenario, "e9-external-close-hedging")
                || !std::strcmp(scenario, "e9-external-close-hedging-ambiguous")
                || !std::strncmp(scenario, "e9-external-close-hedging-indexed", 33)
                || std::strstr(scenario, "-unclaimed") || std::strstr(scenario, "-roundtrip") || std::strstr(scenario, "-joint") || std::strstr(scenario, "-fallback");
            CThostFtdcInvestorPositionField row{};
            std::strcpy(row.BrokerID, "0000");
            std::strcpy(row.InvestorID, "investor");
            std::strcpy(row.ExchangeID, fee_market());
            std::strcpy(row.InstrumentID, fee_symbol());
            std::strcpy(row.TradingDay, "20261201");
            row.HedgeFlag = THOST_FTDC_HF_Speculation;
            row.PosiDirection = THOST_FTDC_PD_Long;
            row.PositionDate = THOST_FTDC_PSD_History;
            row.Position = (filled || !std::strcmp(scenario, "e9-external-close-hedging-partial")) && std::strcmp(scenario, "e9-external-close-hedging-ambiguous")
                && std::strcmp(scenario, "e9-external-close-hedging-indexed")
                && !std::strstr(scenario, "-unclaimed-ambiguous") ? 0 : 1;
            if (std::strstr(scenario, "-roundtrip-partial-close") || (std::strstr(scenario, "-roundtrip-interleaved") && !std::strstr(scenario, "-interleaved-over")) || std::strstr(scenario, "-joint-competitor")) {
                row.PositionDate = THOST_FTDC_PSD_Today;
                row.Position = row.TodayPosition = 1;
            }
            if (std::strstr(scenario, "-fallback-indexed") || std::strstr(scenario, "-fallback-ambiguous") || std::strstr(scenario, "-fallback-open-before")) row.Position = 1;
            if (std::strstr(scenario, "-fallback-competing") || std::strstr(scenario, "-fallback-open-after")) {
                row.PositionDate = THOST_FTDC_PSD_Today;
                row.Position = row.TodayPosition = 1;
            }
            if (!std::strcmp(scenario, "e9-external-close-cancel") && !canceled_) row.ShortFrozen = 1;
            if (std::strstr(scenario, "-roundtrip-dual")) {
                const bool both = std::strstr(scenario, "-dual-both") || std::strstr(scenario, "-dual-missing");
                row.PositionDate = THOST_FTDC_PSD_Today;
                row.Position = row.TodayPosition = (std::strstr(scenario, "-dual-tail") || std::strstr(scenario, "-dual-open-only")) ? 2 : both || std::strstr(scenario, "-dual-long") ? 1 : 0;
                spi_->OnRspQryInvestorPosition(&row, nullptr, id, false);
                if (!std::strstr(scenario, "-dual-missing")) {
                    row.PosiDirection = THOST_FTDC_PD_Short;
                    row.Position = row.TodayPosition = both || std::strstr(scenario, "-dual-short") ? 1 : 0;
                    spi_->OnRspQryInvestorPosition(&row, nullptr, id, false);
                }
            } else {
                spi_->OnRspQryInvestorPosition(&row, nullptr, id, false);
            }
        }
        if (split_reducing()) {
            for (int bucket = 0; bucket < 2; ++bucket) {
                CThostFtdcInvestorPositionField row{};
                std::strcpy(row.BrokerID, "0000");
                std::strcpy(row.InvestorID, "investor");
                std::strcpy(row.InstrumentID, "rb2701");
                std::strcpy(row.ExchangeID, "SHFE");
                std::strcpy(row.TradingDay, "20261201");
                row.HedgeFlag = THOST_FTDC_HF_Speculation;
                row.PosiDirection = THOST_FTDC_PD_Long;
                row.PositionDate = bucket == 0 ? THOST_FTDC_PSD_Today : THOST_FTDC_PSD_History;
                row.Position = close_count_ <= bucket ? 1 : 0;
                row.TodayPosition = bucket == 0 ? row.Position : 0;
                spi_->OnRspQryInvestorPosition(&row, nullptr, id, false);
            }
        }
        if (periodic_recovery && position_queries_ > 1) {
            if (periodic_close_trade_.TradeID[0] != '\0') {
                emit(fee_symbol(), THOST_FTDC_PD_Long, 0);
                emit(fee_symbol(), THOST_FTDC_PD_Short, 0);
            } else {
                emit(fee_symbol(), THOST_FTDC_PD_Long, gross_recovery ? 1 : 2);
                if (gross_recovery) emit(fee_symbol(), THOST_FTDC_PD_Short, 1);
            }
        }
        if (const auto* scenario = std::getenv("CTP_FIXTURE_SEND_SCENARIO");
            scenario && std::strncmp(scenario, "e7-netting-gross-", 17) == 0) {
            const bool zero = std::strcmp(scenario, "e7-netting-gross-zero") == 0;
            const int quantity = zero ? 0 : std::strcmp(scenario, "e7-netting-gross-difference") == 0 ? 2 : 1;
            const auto gross = [&](char direction, bool today) {
                CThostFtdcInvestorPositionField row{};
                std::strcpy(row.BrokerID, "0000");
                std::strcpy(row.InvestorID, "investor");
                std::strcpy(row.ExchangeID, fee_market());
                std::strcpy(row.InstrumentID, fee_symbol());
                std::strcpy(row.TradingDay, "20261201");
                row.HedgeFlag = THOST_FTDC_HF_Speculation;
                row.PosiDirection = direction;
                row.PositionDate = today ? THOST_FTDC_PSD_Today : THOST_FTDC_PSD_History;
                row.Position = quantity;
                row.TodayPosition = today ? quantity : 0;
                spi_->OnRspQryInvestorPosition(&row, nullptr, id, false);
            };
            gross(THOST_FTDC_PD_Long, false);
            if (std::strcmp(scenario, "e7-netting-gross-missing") != 0)
                gross(THOST_FTDC_PD_Short, std::strcmp(scenario, "e7-netting-gross-fill") == 0);
        }
        if (public_mass()) {
            const auto scope = std::getenv("CTP_FIXTURE_MASS_SCOPE");
            const int quantity = scope && std::strcmp(scope, "funded-position-difference") == 0 ? 2
                : scope && std::strcmp(scope, "funded-flat-difference") == 0 ? 0 : 1;
            emit(fee_symbol(), THOST_FTDC_PD_Long, quantity);
        }
        if (lifecycle_fixture()) {
            emit(fee_symbol(), THOST_FTDC_PD_Long, 0);
            emit(fee_symbol(), THOST_FTDC_PD_Short, 0);
            if (!std::strcmp(std::getenv("CTP_FIXTURE_SEND_SCENARIO"), "e5-list-mixed")) {
                emit("m2701", THOST_FTDC_PD_Long, 0, "DCE");
                emit("m2701", THOST_FTDC_PD_Short, 0, "DCE");
            }
        }
        if (scoped_mass_fixture() || scoped_submit_fixture()) emit("hc2701", THOST_FTDC_PD_Long, 1);
        if (scoped_bad_ref()) emit("rb2701", THOST_FTDC_PD_Long, 0);
        if (const int quantity = gap_quantity()) emit("rb2701", THOST_FTDC_PD_Long, quantity);
        if ((worker_close() || covered_recovery() || rollover_recovery()) && close_count_ < 2
            && !(recovered_close_fill() && recovered_close_filled_.load())) emit(close_working_recovery() ? fee_symbol() : "rb2701", THOST_FTDC_PD_Long, 2 - close_count_);
        if (with_settled_trade()) {
            emit("hc2701", THOST_FTDC_PD_Short, 1);
            if (multiple()) {
                emit("rb2701", THOST_FTDC_PD_Long, 2);
                emit("bu2701", THOST_FTDC_PD_Long, 1);
            }
        }
        spi_->OnRspQryInvestorPosition(nullptr, nullptr, id, true);
        return 0;
    }
    int ReqQryInvestorPositionDetail(CThostFtdcQryInvestorPositionDetailField* request, int id) override {
        if (physical_refresh()) {
            std::puts("ERROR: physical refresh must not query opening lot history");
            std::fflush(stdout);
            return -98;
        }
        if (std::strcmp(request->BrokerID, "0000") != 0 ||
            std::strcmp(request->InvestorID, "investor") != 0) return -1;
        if (recovery_fault_ == RecoveryFault::PendingDetail) {
            std::puts("Fixture Trader recovery detail query pending");
            std::fflush(stdout);
            return 0; // Accepted query with deliberately withheld response.
        }
        if (split_reducing()) {
            for (int bucket = 0; bucket < 2; ++bucket) {
                CThostFtdcInvestorPositionDetailField row{};
                std::strcpy(row.BrokerID, "0000");
                std::strcpy(row.InvestorID, "investor");
                std::strcpy(row.InstrumentID, "rb2701");
                std::strcpy(row.ExchangeID, "SHFE");
                std::strcpy(row.TradingDay, "20261201");
                std::strcpy(row.OpenDate, bucket == 0 ? "20261201" : "20261130");
                std::strcpy(row.TradeID, bucket == 0 ? "73" : "74");
                row.HedgeFlag = THOST_FTDC_HF_Speculation;
                row.Direction = THOST_FTDC_D_Buy;
                row.TradeType = '0';
                row.SpecPosiType = '#';
                row.Volume = close_count_ <= bucket ? 1 : 0;
                row.CloseVolume = 1 - row.Volume;
                row.OpenPrice = 3100;
                spi_->OnRspQryInvestorPositionDetail(&row, nullptr, id, false);
            }
        }
        if (worker_close() || covered_recovery() || rollover_recovery()) {
            CThostFtdcInvestorPositionDetailField row{};
            std::strcpy(row.BrokerID, "0000");
            std::strcpy(row.InvestorID, "investor");
            std::strcpy(row.InstrumentID, "rb2701");
            std::strcpy(row.ExchangeID, "SHFE");
            std::strcpy(row.TradingDay, rollover_recovery() ? "20261202" : "20261201");
            std::strcpy(row.OpenDate, "20261201");
            std::strcpy(row.TradeID, (covered_recovery() || rollover_recovery()) ? "75" : "73");
            row.HedgeFlag = THOST_FTDC_HF_Speculation;
            row.Direction = THOST_FTDC_D_Buy;
            row.TradeType = '0';
            row.SpecPosiType = '#';
            const bool recovered_closed = recovered_close_fill() && recovered_close_filled_.load();
            row.Volume = recovered_closed ? 0 : 2 - close_count_;
            row.CloseVolume = recovered_closed ? 1 : (covered_recovery() || rollover_recovery()) ? close_count_ - 1 : close_count_;
            row.OpenPrice = 3100;
            spi_->OnRspQryInvestorPositionDetail(&row, nullptr, id, false);
        }
        if (with_settled_trade()) {
            const std::span<const OpeningTrade> lots = multiple()
                ? std::span<const OpeningTrade>(multiple_trades)
                : std::span<const OpeningTrade>(single_trade);
            for (const auto& trade : lots) {
                CThostFtdcInvestorPositionDetailField row{};
                std::strcpy(row.BrokerID, "0000");
                std::strcpy(row.InvestorID, "investor");
                std::strcpy(row.InstrumentID, trade.instrument);
                std::strcpy(row.ExchangeID, "SHFE");
                std::strcpy(row.TradingDay, overnight() ? "20261202" : "20261201");
                std::strcpy(row.OpenDate, "20261201");
                std::strcpy(row.TradeID, trade.trade_id);
                row.HedgeFlag = THOST_FTDC_HF_Speculation;
                row.Direction = trade.direction;
                row.TradeType = '0';
                row.SpecPosiType = '#';
                row.Volume = std::getenv("CTP_FIXTURE_WRONG_POSITION_DETAIL") ? 2 : 1;
                row.OpenPrice = trade.price;
                spi_->OnRspQryInvestorPositionDetail(&row, nullptr, id, false);
            }
        }
        std::printf("Fixture Trader position detail query completed\n");
        std::fflush(stdout);
        spi_->OnRspQryInvestorPositionDetail(nullptr, nullptr, id, true);
        return 0;
    }
    int ReqQryOrder(CThostFtdcQryOrderField* request, int id) override {
        if (std::strcmp(request->BrokerID, "0000") != 0 ||
            std::strcmp(request->InvestorID, fixture_investor_id()) != 0) return -1;
        if (const auto* scenario = std::getenv("CTP_FIXTURE_SEND_SCENARIO");
            scenario && std::strncmp(scenario, "e9-external-close-", 18) == 0) {
            const bool filled = !std::strcmp(scenario, "e9-external-close-filled")
                || !std::strcmp(scenario, "e9-external-close-unclaimed")
                || !std::strcmp(scenario, "e9-external-close-over")
                || !std::strcmp(scenario, "e9-external-close-hedging")
                || !std::strcmp(scenario, "e9-external-close-hedging-ambiguous")
                || !std::strncmp(scenario, "e9-external-close-hedging-indexed", 33)
                || std::strstr(scenario, "-unclaimed") || std::strstr(scenario, "-roundtrip") || std::strstr(scenario, "-joint") || std::strstr(scenario, "-fallback");
            const bool canceled = canceled_ || !std::strcmp(scenario, "e9-external-close-terminal") || !std::strcmp(scenario, "e9-external-close-hedging-partial");
            active_order_ = private_order_row(canceled, filled, "102", "     43");
            active_order_.SessionID = -43;
            active_order_.Direction = THOST_FTDC_D_Sell;
            const bool roundtrip = std::strstr(scenario, "-roundtrip") != nullptr;
            const bool joint = std::strstr(scenario, "-joint") != nullptr;
            if (joint) {
                if (!std::strstr(scenario, "-joint-mixed")) {
                    auto seed = private_order_row(false, true, "101", "     42");
                    std::strcpy(seed.ExchangeID, fee_market());
                    std::strcpy(seed.InstrumentID, fee_symbol());
                    std::strcpy(seed.InsertTime, "08:59:00");
                    spi_->OnRspQryOrder(&seed, nullptr, id, false);
                }
                const bool partial = std::strstr(scenario, "-joint-partial") != nullptr;
                auto addition = private_order_row(partial, !partial, "103", "     45");
                std::strcpy(addition.ExchangeID, fee_market());
                std::strcpy(addition.InstrumentID, fee_symbol());
                if (std::strstr(scenario, "-joint-prices")) {
                    addition.LimitPrice = 3120;
                    active_order_.LimitPrice = 3130;
                }
                if (partial) {
                    addition.VolumeTotalOriginal = 2;
                    addition.VolumeTraded = 1;
                    addition.VolumeTotal = 1;
                }
                spi_->OnRspQryOrder(&addition, nullptr, id, false);
                if (!std::strstr(scenario, "-joint-competitor") && !std::strstr(scenario, "-joint-mixed")) {
                    active_order_.VolumeTotalOriginal = active_order_.VolumeTraded =
                        std::strstr(scenario, "-joint-partial-over") ? 3 : 2;
                }
            }
            if (roundtrip) {
                const bool partial_open = std::strstr(scenario, "-roundtrip-partial-open") != nullptr;
                auto opening = private_order_row(partial_open, !partial_open, "101", "     42");
                if (partial_open) {
                    opening.VolumeTotalOriginal = 2;
                    opening.VolumeTraded = 1;
                    opening.VolumeTotal = 1;
                } else if (std::strstr(scenario, "-roundtrip-multi-close") || std::strstr(scenario, "-roundtrip-partial-close")) {
                    opening.VolumeTotalOriginal = opening.VolumeTraded = 2;
                } else if (std::strstr(scenario, "-roundtrip-interleaved")) {
                    opening.VolumeTotalOriginal = opening.VolumeTraded = 3;
                }
                std::strcpy(opening.ExchangeID, fee_market());
                std::strcpy(opening.InstrumentID, fee_symbol());
                const bool dual = std::strstr(scenario, "-roundtrip-dual") != nullptr;
                const bool both = std::strstr(scenario, "-dual-both") || std::strstr(scenario, "-dual-missing");
                if (dual && (both || std::strstr(scenario, "-dual-long"))) opening.VolumeTotalOriginal = opening.VolumeTraded = 2;
                spi_->OnRspQryOrder(&opening, nullptr, id, false);
                if (dual) {
                    auto short_open = opening;
                    std::strcpy(short_open.OrderRef, "103");
                    std::strcpy(short_open.OrderSysID, "     45");
                    short_open.Direction = THOST_FTDC_D_Sell;
                    short_open.VolumeTotalOriginal = short_open.VolumeTraded = both || std::strstr(scenario, "-dual-short") ? 2 : 1;
                    spi_->OnRspQryOrder(&short_open, nullptr, id, false);
                    if (std::strstr(scenario, "-dual-ambiguous") || std::strstr(scenario, "-dual-tail") || std::strstr(scenario, "-dual-open-only")) {
                        opening.VolumeTotalOriginal = opening.VolumeTraded = 1;
                        std::strcpy(opening.OrderRef, "105");
                        std::strcpy(opening.OrderSysID, "     47");
                        spi_->OnRspQryOrder(&opening, nullptr, id, false);
                        if (std::strstr(scenario, "-dual-tail")) {
                            std::strcpy(opening.OrderRef, "106");
                            std::strcpy(opening.OrderSysID, "     48");
                            spi_->OnRspQryOrder(&opening, nullptr, id, false);
                        }
                    }
                    if (std::strstr(scenario, "-dual-ambiguous")) active_order_.VolumeTotalOriginal = active_order_.VolumeTraded = 2;
                }
                if (std::strstr(scenario, "-multiple") || std::strstr(scenario, "-roundtrip-sequential")) {
                    std::strcpy(opening.OrderRef, "103");
                    std::strcpy(opening.OrderSysID, "     45");
                    spi_->OnRspQryOrder(&opening, nullptr, id, false);
                }
            }
            if (!std::strcmp(scenario, "e9-external-close-over") || !std::strcmp(scenario, "e9-external-close-hedging-indexed-over") || std::strstr(scenario, "-unclaimed-over") || std::strstr(scenario, "-roundtrip-over") || std::strstr(scenario, "-roundtrip-multiple")) {
                active_order_.VolumeTotalOriginal = 2;
                active_order_.VolumeTraded = 2;
            }
            if (std::strstr(scenario, "-roundtrip-partial-close") || std::strstr(scenario, "-roundtrip-partial-over")) {
                active_order_.OrderStatus = THOST_FTDC_OST_Canceled;
                std::strcpy(active_order_.CancelTime, "09:01:00");
                active_order_.VolumeTotalOriginal = 2;
                active_order_.VolumeTraded = 1;
                active_order_.VolumeTotal = 1;
            }
            if (!std::strcmp(scenario, "e9-external-close-hedging-partial")) {
                active_order_.VolumeTotalOriginal = 2;
                active_order_.VolumeTraded = 1;
                active_order_.VolumeTotal = 1;
            }
            if (std::strstr(scenario, "-roundtrip-interleaved")) {
                active_order_.VolumeTotalOriginal = active_order_.VolumeTraded =
                    std::strstr(scenario, "-interleaved-over") ? 3 : 2;
            }
            active_order_.CombOffsetFlag[0] = generic_fee_close() ? THOST_FTDC_OF_Close
                : (roundtrip || joint) && !std::strstr(scenario, "-yesterday") && !std::strstr(scenario, "-joint-mixed")
                    ? THOST_FTDC_OF_CloseToday : THOST_FTDC_OF_CloseYesterday;
            std::strcpy(active_order_.ExchangeID, fee_market());
            std::strcpy(active_order_.InstrumentID, fee_symbol());
            if (std::strstr(scenario, "-fallback-open-before") && !generic_fee_close()) active_order_.CombOffsetFlag[0] = THOST_FTDC_OF_CloseToday;
            if (!std::strstr(scenario, "-dual-open-only")) spi_->OnRspQryOrder(&active_order_, nullptr, id, false);
            if (std::strstr(scenario, "-roundtrip-dual")) {
                auto short_close = active_order_;
                std::strcpy(short_close.OrderRef, "104");
                std::strcpy(short_close.OrderSysID, "     46");
                short_close.Direction = THOST_FTDC_D_Buy;
                short_close.VolumeTotalOriginal = short_close.VolumeTraded = std::strstr(scenario, "-dual-over") ? 2 : 1;
                spi_->OnRspQryOrder(&short_close, nullptr, id, false);
            }
            if (std::strstr(scenario, "-fallback-shared") || std::strstr(scenario, "-fallback-competing") || std::strstr(scenario, "-fallback-open-")) {
                auto second = active_order_;
                std::strcpy(second.OrderRef, "103");
                std::strcpy(second.OrderSysID, "     45");
                if (std::strstr(scenario, "-fallback-competing") || std::strstr(scenario, "-fallback-open-")) {
                    second.Direction = THOST_FTDC_D_Buy;
                    second.CombOffsetFlag[0] = THOST_FTDC_OF_Open;
                }
                spi_->OnRspQryOrder(&second, nullptr, id, false);
                if (std::strstr(scenario, "-fallback-shared")) {
                    std::strcpy(second.OrderRef, "104");
                    std::strcpy(second.OrderSysID, "     46");
                    spi_->OnRspQryOrder(&second, nullptr, id, false);
                }
            }
            if (std::strstr(scenario, "-joint-mixed")) {
                auto second = active_order_;
                std::strcpy(second.OrderRef, "104");
                std::strcpy(second.OrderSysID, "     46");
                second.CombOffsetFlag[0] = THOST_FTDC_OF_CloseToday;
                spi_->OnRspQryOrder(&second, nullptr, id, false);
            }
            if (!std::strcmp(scenario, "e9-external-close-hedging-indexed-both") || std::strstr(scenario, "-roundtrip-multi-close") || std::strstr(scenario, "-roundtrip-sequential")) {
                auto second = active_order_;
                std::strcpy(second.OrderRef, std::strstr(scenario, "-roundtrip-sequential") ? "104" : "103");
                std::strcpy(second.OrderSysID, std::strstr(scenario, "-roundtrip-sequential") ? "     46" : "     45");
                spi_->OnRspQryOrder(&second, nullptr, id, false);
            }
        }
        if (const auto* scenario = std::getenv("CTP_FIXTURE_SEND_SCENARIO");
            scenario && std::strcmp(scenario, "e8-release-recovery") == 0) {
            if (!canceled_) active_order_ = private_order_row(false, false, "101", "     42");
            spi_->OnRspQryOrder(&active_order_, nullptr, id, false);
        }
        if (const auto* scenario = std::getenv("CTP_FIXTURE_SEND_SCENARIO");
            scenario && std::strcmp(scenario, "e7-netting-gross-fill") == 0) {
            auto row = private_order_row(false, true, "102", "     43");
            std::strcpy(row.ExchangeID, fee_market());
            std::strcpy(row.InstrumentID, fee_symbol());
            row.Direction = THOST_FTDC_D_Sell;
            spi_->OnRspQryOrder(&row, nullptr, id, false);
        }
        if (const auto* phase = std::getenv("CTP_FIXTURE_DATED_INVENTORY")) {
            if (std::strcmp(phase, "after") == 0) {
                auto rb = private_order_row(false, false, "101", "     42");
                std::strcpy(rb.InstrumentID, "rb2901");
                std::strcpy(rb.TradingDay, "20261202");
                std::strcpy(rb.InsertDate, "20261202");
                rb.Direction = THOST_FTDC_D_Sell;
                rb.CombOffsetFlag[0] = THOST_FTDC_OF_CloseYesterday;
                spi_->OnRspQryOrder(&rb, nullptr, id, false);
                auto hc = private_order_row(false, false, "102", "     43");
                std::strcpy(hc.InstrumentID, "hc2701");
                std::strcpy(hc.TradingDay, "20261202");
                std::strcpy(hc.InsertDate, "20261202");
                hc.Direction = THOST_FTDC_D_Buy;
                hc.CombOffsetFlag[0] = THOST_FTDC_OF_CloseToday;
                spi_->OnRspQryOrder(&hc, nullptr, id, false);
            } else if (std::strcmp(phase, "before") != 0) {
                return -98;
            }
            spi_->OnRspQryOrder(nullptr, nullptr, id, true);
            return 0;
        }
        if (const char* recovery = std::getenv("CTP_FIXTURE_RUNTIME_CANCELED_FILL")) {
            if (std::getenv("CTP_FIXTURE_QUERY_CANCEL_NOTICE")) {
                auto order = private_order_row(false, false, "27", "   123");
                std::strcpy(order.TradingDay, std::getenv("CTP_FIXTURE_LOGIN_DAY"));
                std::strcpy(order.InsertDate, order.TradingDay);
                std::strcpy(order.InsertTime, "00:00:00");
                order.VolumeTotalOriginal = 2;
                order.VolumeTotal = 2;
                spi_->OnRspQryOrder(&order, nullptr, id, true);
                return 0;
            }
            const bool after_cancel = std::strcmp(recovery, "trade-after-cancel") == 0;
            if (!after_cancel && std::strcmp(recovery, "over-cancel-quantity") != 0) {
                spi_->OnRspQryOrder(nullptr, nullptr, id, true);
                return 0;
            }
            auto order = private_order_row(true, false, "27", "   123");
            queried_open_ = private_trade_row();
            const std::time_t local = stamp_current(order, queried_open_) + 8 * 3600 - (after_cancel ? 1 : 0);
            std::tm canceled{};
            gmtime_r(&local, &canceled);
            std::strftime(order.InsertDate, sizeof(order.InsertDate), "%Y%m%d", &canceled);
            std::strftime(order.InsertTime, sizeof(order.InsertTime), "%H:%M:%S", &canceled);
            std::strcpy(order.CancelTime, order.InsertTime);
            order.VolumeTotalOriginal = 2;
            order.VolumeTotal = 2;
            spi_->OnRspQryOrder(&order, nullptr, id, true);
            return 0;
        }
        if (const auto pending = std::getenv("CTP_FIXTURE_RUNTIME_ORDER_FILE")) {
            if (std::getenv("CTP_FIXTURE_RECEIPT_FILL")) {
                if (!runtime_initial_order_seen_) {
                    runtime_initial_order_seen_ = true;
                    receipt_order_ = private_order_row(false, false, "102", "     43");
                    receipt_trade_ = private_trade_row();
                    std::strcpy(receipt_trade_.OrderRef, "102");
                    std::strcpy(receipt_trade_.OrderSysID, "     43");
                    stamp_current(receipt_order_, receipt_trade_);
                    receipt_ready_.store(true);
                    std::puts("Fixture Trader initial order coverage completed");
                } else {
                    ++receipt_queries_;
                    if (receipt_queries_ == 1 && !receipt_filled_.load()) {
                        std::puts("Fixture Trader collected accepted order receipt");
                    } else if (receipt_queries_ == 2 && receipt_filled_.load()) {
                        std::puts("Fixture Trader collected fresh filled order receipt");
                    } else {
                        std::puts("ERROR: unexpected receipt query sequence");
                        std::fflush(stdout);
                        return -98;
                    }
                }
                auto row = receipt_order_;
                if (receipt_filled_.load()) {
                    row.OrderStatus = THOST_FTDC_OST_AllTraded;
                    row.VolumeTraded = 1;
                    row.VolumeTotal = 0;
                }
                std::fflush(stdout);
                spi_->OnRspQryOrder(&row, nullptr, id, true);
                return 0;
            }
            if (!runtime_initial_order_seen_) {
                runtime_initial_order_seen_ = true;
                std::puts("Fixture Trader initial order coverage completed");
                std::fflush(stdout);
                spi_->OnRspQryOrder(nullptr, nullptr, id, true);
                return 0;
            }
            if (std::getenv("CTP_FIXTURE_REPORT_CONTINUITY")) {
                if (const int old = runtime_completed_request_.load()) {
                    // A stale row and terminal from the earlier request
                    // precede the current query's legitimate response.
                    if (old == id || runtime_followup_seen_) {
                        std::puts("ERROR: reused or duplicate report continuity request");
                        std::fflush(stdout);
                        return -98;
                    }
                    runtime_followup_seen_ = true;
                    auto stale = private_order_row(false, false, "101", "     42");
                    const auto continuity = std::getenv("CTP_FIXTURE_REPORT_CONTINUITY");
                    const bool live_node = std::strcmp(continuity, "live-node") == 0;
                    auto fresh = private_order_row(live_node, false, "102", "     43");
                    std::printf("Fixture Trader injected old request %d before fresh request %d\n", old, id);
                    std::fflush(stdout);
                    spi_->OnRspQryOrder(&stale, nullptr, old, false);
                    spi_->OnRspQryOrder(nullptr, nullptr, old, true);
                    spi_->OnRspQryOrder(&fresh, nullptr, id, true);
                    return 0;
                }
                if (runtime_pending_request_.load() != 0) {
                    std::puts("ERROR: concurrent native report requests");
                    std::fflush(stdout);
                    return -98;
                }
                runtime_pending_request_.store(id);
            }
            // The first mass status was empty and complete. The next
            // query belongs to a standard report collection.
            // Its partial row must never be applied as a complete report.
            auto partial = private_order_row(false, false, "101", "     42");
            spi_->OnRspQryOrder(&partial, nullptr, id, false);
            auto marker = std::fopen(pending, "w");
            if (!marker) return -98;
            if (std::fclose(marker) != 0) return -98;
            std::puts("Fixture Trader runtime order query pending");
            std::fflush(stdout);
            const auto scenario = std::getenv("CTP_FIXTURE_SEND_SCENARIO");
            if (scenario && (std::strcmp(scenario, "runtime-private-stop") == 0
                    || std::strcmp(scenario, "runtime-timeout-recovery") == 0)) {
                // A different native order is an authoritative private
                // observation, not a response row of the canceled query.
                auto actual = private_order_row(false, false, "102", "     43");
                std::puts("Fixture Trader runtime private order during query");
                std::fflush(stdout);
                spi_->OnRtnOrder(&actual);
            }
            return 0;
        }
        if (const auto pending = std::getenv("CTP_FIXTURE_PENDING_ORDER_FILE")) {
            // A valid partial row is not a complete mass status. Withhold
            // the terminal response while the host stops or times out.
            auto row = private_order_row(false, false, "101", "     42");
            spi_->OnRspQryOrder(&row, nullptr, id, false);
            auto marker = std::fopen(pending, "w");
            if (!marker) return -98;
            if (std::fclose(marker) != 0) return -98;
            std::puts("Fixture Trader startup order query pending");
            std::fflush(stdout);
            return 0;
        }
        if (public_mass()) {
            auto order = private_order_row(false, true, "27", "   123");
            queried_open_ = private_trade_row();
            const auto traded_at = stamp_current(order, queried_open_);
            if (const char* recovery = std::getenv("CTP_FIXTURE_CANCELED_RECOVERY");
                recovery && (std::strcmp(recovery, "partial") == 0 ||
                             std::strcmp(recovery, "trade-after-cancel") == 0)) {
                order.OrderStatus = THOST_FTDC_OST_Canceled;
                order.VolumeTotalOriginal = 2;
                order.VolumeTotal = 1;
                const bool conflict = std::strcmp(recovery, "trade-after-cancel") == 0;
                const std::time_t local = traded_at + 8 * 3600 - (conflict ? 1 : 0);
                std::tm canceled{};
                gmtime_r(&local, &canceled);
                std::strftime(order.InsertDate, sizeof(order.InsertDate), "%Y%m%d", &canceled);
                std::strftime(order.InsertTime, sizeof(order.InsertTime), "%H:%M:%S", &canceled);
                std::strcpy(order.CancelTime, order.InsertTime);
            }
            if (const auto replay = std::getenv("CTP_FIXTURE_REPLAY_TIME")) {
                if (std::strlen(replay) != 16) return -1;
                std::memcpy(queried_open_.TradeDate, replay, 8);
                std::strcpy(queried_open_.TradeTime, replay + 8);
                std::strcpy(order.InsertDate, queried_open_.TradeDate);
                std::strcpy(order.InsertTime, queried_open_.TradeTime);
            }
            std::printf("Fixture public opening timestamp %s%s\n", queried_open_.TradeDate, queried_open_.TradeTime);
            std::fflush(stdout);
            if (scoped_mass_fixture()) {
                auto other = order;
                std::strcpy(other.InstrumentID, "hc2701");
                std::strcpy(other.OrderRef, "29");
                std::strcpy(other.OrderSysID, "   125");
                spi_->OnRspQryOrder(&other, nullptr, id, false);
            }
            spi_->OnRspQryOrder(&order, nullptr, id, true);
            return 0;
        }
        if (scoped_submit_fixture()) {
            auto other = private_order_row(false, true, scoped_bad_ref() ? "BAD" : "105", "   125");
            std::strcpy(other.InstrumentID, "hc2701");
            spi_->OnRspQryOrder(&other, nullptr, id, false);
        }
        if (std::getenv("CTP_FIXTURE_SCOPED_ORDER_QUERY")) {
            if (request->InstrumentID[0] != '\0') {
                if (std::strcmp(request->ExchangeID, "SHFE") != 0 ||
                    std::strcmp(request->InstrumentID, "rb2701") != 0) return -1;
                auto row = private_order_row(false, false, "101", "     42");
                const char* scenario = std::getenv("CTP_FIXTURE_SEND_SCENARIO");
                if (scenario && std::strcmp(scenario, "insert-unknown-query") == 0 && inserted_) {
                    // Another order with identical economics is not the
                    // pending local submit. Exact native selectors decide.
                    auto unrelated = active_order_;
                    std::strcpy(unrelated.OrderRef, "102");
                    std::strcpy(unrelated.OrderSysID, "     43");
                    spi_->OnRspQryOrder(&unrelated, nullptr, id, false);
                    std::puts("Fixture Trader resolved pending query by original native selector");
                    std::fflush(stdout);
                    spi_->OnRspQryOrder(&active_order_, nullptr, id, true);
                    return 0;
                }
                if (scenario && std::strcmp(scenario, "r1-query-canceled") == 0 && inserted_) {
                    // No cancellation command and no private order update.
                    // Only the native status report can reconcile the Core order.
                    row = private_order_row(true, false, "101", "     42");
                    std::puts("Fixture Trader received scoped query for accepted order");
                    std::fflush(stdout);
                    spi_->OnRspQryOrder(&row, nullptr, id, true);
                    return 0;
                }
                if (scenario && std::strcmp(scenario, "r1-query") == 0 && inserted_) {
                    row.OrderStatus = THOST_FTDC_OST_AllTraded;
                    row.VolumeTraded = 1;
                    row.VolumeTotal = 0;
                    auto trade = private_trade_row();
                    std::strcpy(trade.OrderRef, row.OrderRef);
                    std::strcpy(trade.OrderSysID, row.OrderSysID);
                    std::strcpy(trade.TradeID, "75");
                    std::puts("Fixture Trader received scoped query for accepted order");
                    std::fflush(stdout);
                    spi_->OnRspQryOrder(&row, nullptr, id, false);
                    spi_->OnRtnTrade(&trade);
                    spi_->OnRtnOrder(&row);
                    spi_->OnRspQryOrder(nullptr, nullptr, id, true);
                    return 0;
                }
                spi_->OnRspQryOrder(&row, nullptr, id + 1, true);
                spi_->OnRspQryOrder(&row, nullptr, id, false);
            }
            spi_->OnRspQryOrder(nullptr, nullptr, id, true);
            return 0;
        }
        for (const auto& trade : trades()) {
            CThostFtdcOrderField row{};
            std::strcpy(row.BrokerID, "0000");
            std::strcpy(row.InvestorID, "investor");
            std::strcpy(row.AccountID, "funds");
            std::strcpy(row.CurrencyID, "CNY");
            std::strcpy(row.ExchangeID, "SHFE");
            std::strcpy(row.InstrumentID, trade.instrument);
            std::strcpy(row.OrderSysID, trade.order_id);
            std::strcpy(row.OrderRef, trade.order_id);
            row.FrontID = 1;
            row.SessionID = 2;
            std::strcpy(row.TradingDay, "20261201");
            std::strcpy(row.InsertDate, "20261130");
            std::strcpy(row.InsertTime, "21:00:47");
            row.Direction = trade.direction;
            row.OrderStatus = THOST_FTDC_OST_AllTraded;
            row.OrderSubmitStatus = THOST_FTDC_OSS_InsertSubmitted;
            row.OrderPriceType = THOST_FTDC_OPT_LimitPrice;
            row.TimeCondition = THOST_FTDC_TC_GFD;
            row.VolumeCondition = THOST_FTDC_VC_AV;
            row.ContingentCondition = THOST_FTDC_CC_Immediately;
            row.ForceCloseReason = THOST_FTDC_FCC_NotForceClose;
            row.CombOffsetFlag[0] = THOST_FTDC_OF_Open;
            row.CombHedgeFlag[0] = THOST_FTDC_HF_Speculation;
            row.LimitPrice = trade.limit;
            row.VolumeTotalOriginal = 1;
            row.VolumeTraded = 1;
            spi_->OnRspQryOrder(&row, nullptr, id, false);
            if (recovery_fault_ == RecoveryFault::NewOrder) {
                std::strcpy(row.OrderSysID, "43");
                std::strcpy(row.OrderRef, "43");
                std::strcpy(row.InsertTime, "21:00:49");
                row.OrderStatus = THOST_FTDC_OST_NoTradeQueueing;
                row.OrderSubmitStatus = THOST_FTDC_OSS_Accepted;
                row.VolumeTraded = 0;
                row.VolumeTotal = 1;
                spi_->OnRspQryOrder(&row, nullptr, id, false);
            }
        }
        const char* recovery = std::getenv("CTP_FIXTURE_EXPLICIT_RECONCILIATION");
        if (recovery) {
            const bool cancel = std::strcmp(recovery, "explicit") == 0;
            auto row = private_order_row(cancel && lifecycle_reopened(), false, "101", "     42");
            if (!cancel) {
                row.VolumeTotalOriginal = 2;
                row.VolumeTraded = gap_quantity();
                row.VolumeTotal = 2 - row.VolumeTraded;
                if (row.VolumeTraded) row.OrderStatus = row.VolumeTotal
                    ? THOST_FTDC_OST_PartTradedQueueing : THOST_FTDC_OST_AllTraded;
            }
            row.SessionID = -43;
            spi_->OnRspQryOrder(&row, nullptr, id, false);
        }
        if (multi_cancel_fixture()) {
            for (int i = 0; i < 3; ++i) {
                auto row = multi_cancel_row(i);
                spi_->OnRspQryOrder(&row, nullptr, id, false);
            }
        }
        if (const char* scenario = std::getenv("CTP_FIXTURE_SEND_SCENARIO");
            scenario && std::strcmp(scenario, "r3-unconfirmed-ambiguous") == 0) {
            auto row = private_order_row(false, false, "101", "     42");
            spi_->OnRspQryOrder(&row, nullptr, id, false);
            std::puts("Fixture Trader returned an unassociated prior-session order");
        }
        if (prior_active_observation()) {
            // Complete current-day query, no historical order evidence.
            // Same raw system ID as the prior-day cached order.
            auto row = private_order_row(false, false, "101", "     42");
            row.SessionID = -44;
            std::strcpy(row.TradingDay, "20261202");
            std::strcpy(row.InsertDate, "20261202");
            spi_->OnRspQryOrder(&row, nullptr, id, false);
            std::puts("Fixture Trader observed independent current-day order");
        }
        if (working_recovery()) {
            if (!canceled_) {
                active_order_ = private_order_row(false, false, "101", "     42");
                active_order_.SessionID = -43; // previous native session
            }
            spi_->OnRspQryOrder(&active_order_, nullptr, id, false);
        }
        if (covered_recovery()) {
            auto seed = private_order_row(false, true, "101", "     42");
            if (close_working_recovery()) {
                std::strcpy(seed.ExchangeID, fee_market());
                std::strcpy(seed.InstrumentID, fee_symbol());
            }
            spi_->OnRspQryOrder(&seed, nullptr, id, false);
            if (recovered_close_fill()) {
                auto row = recovered_close_order(recovered_close_filled_.load());
                spi_->OnRspQryOrder(&row, nullptr, id, false);
            } else if (close_working_recovery()) {
                if (!canceled_) {
                    active_order_ = private_order_row(false, false, "102", "     43");
                    active_order_.SessionID = -43;
                    active_order_.Direction = THOST_FTDC_D_Sell;
                    active_order_.CombOffsetFlag[0] = generic_fee_close() ? THOST_FTDC_OF_Close : THOST_FTDC_OF_CloseToday;
                    std::strcpy(active_order_.ExchangeID, fee_market());
                    std::strcpy(active_order_.InstrumentID, fee_symbol());
                    std::strcpy(active_order_.InsertTime, "09:01:00");
                }
                spi_->OnRspQryOrder(&active_order_, nullptr, id, false);
            } else if (close_count_ == 2) spi_->OnRspQryOrder(&close_orders_[0], nullptr, id, false);
        }
        if (rollover_recovery() && close_count_ == 2) {
            // The previous day's order is not part of this query.
            spi_->OnRspQryOrder(&close_orders_[0], nullptr, id, false);
        }
        if (worker_close() || split_reducing()) {
            auto seed = private_order_row(false, true, "27", "   123");
            seed.VolumeTotalOriginal = split_reducing() ? 1 : 2;
            seed.VolumeTraded = seed.VolumeTotalOriginal;
            spi_->OnRspQryOrder(&seed, nullptr, id, false);
            for (int i = 0; i < close_count_; ++i) spi_->OnRspQryOrder(&close_orders_[i], nullptr, id, false);
        }
        const char* scenario = std::getenv("CTP_FIXTURE_SEND_SCENARIO");
        if (inserted_ && scenario && std::strcmp(scenario, "insert-unknown-accepted") == 0) {
            ++refresh_order_queries_;
            spi_->OnRspQryOrder(&active_order_, nullptr, id, false);
            // Inject a real SPI observation between query rows and the
            // terminal response. Even identical economics invalidate a cut.
            if (refresh_order_queries_ == 2 || refresh_order_queries_ == 3) spi_->OnRtnOrder(&active_order_);
        }
        std::puts("Fixture Trader order query completed");
        std::fflush(stdout);
        spi_->OnRspQryOrder(nullptr, nullptr, id, true);
        return 0;
    }
    int ReqQryTrade(CThostFtdcQryTradeField* request, int id) override {
        if (const auto* scenario = std::getenv("CTP_FIXTURE_SEND_SCENARIO");
            scenario && (!std::strcmp(scenario, "e9-external-close-filled")
                || !std::strcmp(scenario, "e9-external-close-unclaimed")
                || !std::strcmp(scenario, "e9-external-close-over")
                || !std::strncmp(scenario, "e9-external-close-hedging", 24)
                || !std::strncmp(scenario, "e9-external-close-netting-unclaimed", 34)
                || std::strstr(scenario, "-roundtrip") || std::strstr(scenario, "-joint") || std::strstr(scenario, "-fallback"))) {
            if (std::strcmp(request->BrokerID, "0000") != 0 ||
                std::strcmp(request->InvestorID, "investor") != 0) return -1;
            auto row = private_trade_row();
            std::strcpy(row.OrderRef, "102");
            std::strcpy(row.OrderSysID, "     43");
            std::strcpy(row.TradeID, "76");
            std::strcpy(row.ExchangeID, fee_market());
            std::strcpy(row.InstrumentID, fee_symbol());
            const bool roundtrip = std::strstr(scenario, "-roundtrip") != nullptr;
            const bool joint = std::strstr(scenario, "-joint") != nullptr;
            if (joint) {
                if (!std::strstr(scenario, "-joint-mixed")) {
                    auto seed = row;
                    std::strcpy(seed.OrderRef, "101");
                    std::strcpy(seed.OrderSysID, "     42");
                    std::strcpy(seed.TradeID, "75");
                    std::strcpy(seed.TradeTime, std::strstr(scenario, "-joint-history") ? "09:00:03" : "08:59:01");
                    seed.Direction = THOST_FTDC_D_Buy;
                    seed.OffsetFlag = THOST_FTDC_OF_Open;
                    spi_->OnRspQryTrade(&seed, nullptr, id, false);
                }
                auto addition = row;
                std::strcpy(addition.OrderRef, "103");
                std::strcpy(addition.OrderSysID, "     45");
                std::strcpy(addition.TradeID, "78");
                addition.Direction = THOST_FTDC_D_Buy;
                addition.OffsetFlag = THOST_FTDC_OF_Open;
                if (std::strstr(scenario, "-joint-prices")) {
                    addition.Price = 3120;
                    row.Price = 3130;
                }
                if (std::strstr(scenario, "-joint-reverse")) std::strcpy(addition.TradeTime, "09:00:03");
                if (std::strstr(scenario, "-joint-tie")) std::strcpy(addition.TradeTime, "09:00:02");
                spi_->OnRspQryTrade(&addition, nullptr, id, false);
                std::strcpy(row.TradeTime, std::strstr(scenario, "-joint-history") ? "09:00:04" : "09:00:02");
                if (!std::strstr(scenario, "-joint-competitor") && !std::strstr(scenario, "-joint-mixed")) {
                    row.Volume = std::strstr(scenario, "-joint-partial-over") ? 3 : 2;
                }
            }
            if (roundtrip) {
                auto opening = row;
                std::strcpy(opening.OrderRef, "101");
                std::strcpy(opening.OrderSysID, "     42");
                std::strcpy(opening.TradeID, "75");
                opening.Direction = THOST_FTDC_D_Buy;
                opening.OffsetFlag = THOST_FTDC_OF_Open;
                if (std::strstr(scenario, "-roundtrip-multi-close") || std::strstr(scenario, "-roundtrip-partial-close") || std::strstr(scenario, "-roundtrip-interleaved")) opening.Volume = 2;
                if (std::strstr(scenario, "-reverse")) std::strcpy(opening.TradeTime, "09:00:03");
                const bool dual = std::strstr(scenario, "-roundtrip-dual") != nullptr;
                const bool both = std::strstr(scenario, "-dual-both") || std::strstr(scenario, "-dual-missing");
                if (dual && (both || std::strstr(scenario, "-dual-long"))) opening.Volume = 2;
                spi_->OnRspQryTrade(&opening, nullptr, id, false);
                if (dual) {
                    auto short_open = opening;
                    std::strcpy(short_open.OrderRef, "103");
                    std::strcpy(short_open.OrderSysID, "     45");
                    std::strcpy(short_open.TradeID, "78");
                    short_open.Direction = THOST_FTDC_D_Sell;
                    short_open.Volume = both || std::strstr(scenario, "-dual-short") ? 2 : 1;
                    if (std::strstr(scenario, "-dual-staggered")) std::strcpy(short_open.TradeTime, "09:00:02");
                    spi_->OnRspQryTrade(&short_open, nullptr, id, false);
                    if (std::strstr(scenario, "-dual-ambiguous") || std::strstr(scenario, "-dual-tail") || std::strstr(scenario, "-dual-open-only")) {
                        opening.Volume = 1;
                        std::strcpy(opening.OrderRef, "105");
                        std::strcpy(opening.OrderSysID, "     47");
                        std::strcpy(opening.TradeID, "80");
                        if (std::strstr(scenario, "-dual-tail")) std::strcpy(opening.TradeTime, "09:00:03");
                        spi_->OnRspQryTrade(&opening, nullptr, id, false);
                        if (std::strstr(scenario, "-dual-tail")) {
                            std::strcpy(opening.OrderRef, "106");
                            std::strcpy(opening.OrderSysID, "     48");
                            std::strcpy(opening.TradeID, "81");
                            spi_->OnRspQryTrade(&opening, nullptr, id, false);
                        }
                    }
                    if (std::strstr(scenario, "-dual-ambiguous")) row.Volume = 2;
                }
                if (std::strstr(scenario, "-roundtrip-interleaved")) {
                    opening.Volume = 1;
                    std::strcpy(opening.TradeID, "79");
                    std::strcpy(opening.TradeTime, "09:00:03");
                    spi_->OnRspQryTrade(&opening, nullptr, id, false);
                }
                if (std::strstr(scenario, "-multiple") || std::strstr(scenario, "-roundtrip-sequential")) {
                    std::strcpy(opening.OrderRef, "103");
                    std::strcpy(opening.OrderSysID, "     45");
                    std::strcpy(opening.TradeID, "78");
                    if (std::strstr(scenario, "-roundtrip-sequential")) std::strcpy(opening.TradeTime, "09:00:03");
                    spi_->OnRspQryTrade(&opening, nullptr, id, false);
                }
                if (!std::strstr(scenario, "-tie")) std::strcpy(row.TradeTime, "09:00:02");
            }
            row.Direction = THOST_FTDC_D_Sell;
            row.OffsetFlag = generic_fee_close() ? THOST_FTDC_OF_Close
                : (roundtrip || joint) && !std::strstr(scenario, "-yesterday") && !std::strstr(scenario, "-joint-mixed")
                    ? THOST_FTDC_OF_CloseToday : THOST_FTDC_OF_CloseYesterday;
            if (!std::strcmp(scenario, "e9-external-close-over") || !std::strcmp(scenario, "e9-external-close-hedging-indexed-over") || std::strstr(scenario, "-unclaimed-over") || std::strstr(scenario, "-roundtrip-over") || std::strstr(scenario, "-roundtrip-multiple")) row.Volume = 2;
            if (std::strstr(scenario, "-fallback-competing") || std::strstr(scenario, "-fallback-open-")) std::strcpy(row.TradeTime, "09:00:02");
            if (std::strstr(scenario, "-fallback-open-before") && !generic_fee_close()) row.OffsetFlag = THOST_FTDC_OF_CloseToday;
            if (!std::strstr(scenario, "-dual-open-only")) spi_->OnRspQryTrade(&row, nullptr, id, false);
            if (std::strstr(scenario, "-roundtrip-dual")) {
                auto short_close = row;
                std::strcpy(short_close.OrderRef, "104");
                std::strcpy(short_close.OrderSysID, "     46");
                std::strcpy(short_close.TradeID, "79");
                std::strcpy(short_close.TradeTime, std::strstr(scenario, "-dual-staggered") ? "09:00:03" : "09:00:02");
                short_close.Direction = THOST_FTDC_D_Buy;
                short_close.Volume = std::strstr(scenario, "-dual-over") ? 2 : 1;
                spi_->OnRspQryTrade(&short_close, nullptr, id, false);
            }
            if (std::strstr(scenario, "-fallback-shared") || std::strstr(scenario, "-fallback-competing") || std::strstr(scenario, "-fallback-open-")) {
                auto second = row;
                std::strcpy(second.OrderRef, "103");
                std::strcpy(second.OrderSysID, "     45");
                std::strcpy(second.TradeID, "78");
                if (std::strstr(scenario, "-fallback-competing") || std::strstr(scenario, "-fallback-open-")) {
                    second.Direction = THOST_FTDC_D_Buy;
                    second.OffsetFlag = THOST_FTDC_OF_Open;
                    std::strcpy(second.TradeTime, std::strstr(scenario, "-fallback-open-after") ? "09:00:03" : "09:00:01");
                }
                spi_->OnRspQryTrade(&second, nullptr, id, false);
                if (std::strstr(scenario, "-fallback-shared")) {
                    std::strcpy(second.OrderRef, "104");
                    std::strcpy(second.OrderSysID, "     46");
                    std::strcpy(second.TradeID, "79");
                    spi_->OnRspQryTrade(&second, nullptr, id, false);
                }
            }
            if (std::strstr(scenario, "-joint-mixed")) {
                std::strcpy(row.OrderRef, "104");
                std::strcpy(row.OrderSysID, "     46");
                std::strcpy(row.TradeID, "79");
                std::strcpy(row.TradeTime, "09:00:03");
                row.OffsetFlag = THOST_FTDC_OF_CloseToday;
                spi_->OnRspQryTrade(&row, nullptr, id, false);
            }
            if (std::strstr(scenario, "-roundtrip-interleaved")) {
                row.Volume = std::strstr(scenario, "-interleaved-over") ? 2 : 1;
                std::strcpy(row.TradeID, "80");
                std::strcpy(row.TradeTime, "09:00:04");
                spi_->OnRspQryTrade(&row, nullptr, id, false);
            }
            if (!std::strcmp(scenario, "e9-external-close-hedging-indexed-both") || std::strstr(scenario, "-roundtrip-multi-close") || std::strstr(scenario, "-roundtrip-sequential")) {
                std::strcpy(row.OrderRef, std::strstr(scenario, "-roundtrip-sequential") ? "104" : "103");
                std::strcpy(row.OrderSysID, std::strstr(scenario, "-roundtrip-sequential") ? "     46" : "     45");
                std::strcpy(row.TradeID, std::strstr(scenario, "-roundtrip-sequential") ? "79" : "78");
                if (std::strstr(scenario, "-roundtrip-sequential")) std::strcpy(row.TradeTime, "09:00:04");
                spi_->OnRspQryTrade(&row, nullptr, id, false);
            }
        }
        if (const auto* scenario = std::getenv("CTP_FIXTURE_SEND_SCENARIO");
            scenario && std::strcmp(scenario, "e7-netting-gross-fill") == 0) {
            if (std::strcmp(request->BrokerID, "0000") != 0 ||
                std::strcmp(request->InvestorID, "investor") != 0) return -1;
            auto row = private_trade_row();
            std::strcpy(row.OrderRef, "102");
            std::strcpy(row.OrderSysID, "     43");
            std::strcpy(row.TradeID, "75");
            std::strcpy(row.ExchangeID, fee_market());
            std::strcpy(row.InstrumentID, fee_symbol());
            row.Direction = THOST_FTDC_D_Sell;
            spi_->OnRspQryTrade(&row, nullptr, id, false);
        }
        if (const auto recovery = std::getenv("CTP_FIXTURE_RUNTIME_CANCELED_FILL")) {
            if (std::strcmp(request->BrokerID, "0000") != 0 ||
                std::strcmp(request->InvestorID, "investor") != 0) return -1;
            const bool gross = std::strcmp(recovery, "periodic-gross") == 0 ||
                std::strcmp(recovery, "periodic-zero") == 0;
            const bool periodic = gross || std::strcmp(recovery, "periodic") == 0;
            const bool queued_cancel = std::getenv("CTP_FIXTURE_QUERY_CANCEL_NOTICE") != nullptr;
            if (!runtime_canceled_fill_startup_queried_) {
                runtime_canceled_fill_startup_queried_ = true;
                // The first snapshot omits the fill. Its execution is
                // already inside the later reconciliation request's window.
                if (!periodic && !queued_cancel && queried_open_.TradeID[0] == '\0') {
                    auto order = private_order_row(false, true, "27", "   123");
                    queried_open_ = private_trade_row();
                    stamp_current(order, queried_open_);
                }
                spi_->OnRspQryTrade(nullptr, nullptr, id, true);
                return 0;
            }
            if (periodic) {
                if (position_queries_ < 2 || queried_open_.TradeID[0] == '\0') return -98;
                auto second = queried_open_;
                std::strcpy(second.OrderRef, "28");
                std::strcpy(second.OrderSysID, "   124");
                std::strcpy(second.TradeID, "74");
                if (gross) second.Direction = THOST_FTDC_D_Sell;
                const bool closed = periodic_close_trade_.TradeID[0] != '\0';
                std::puts(closed ? "Fixture Trader returned the two closing fills to periodic reconciliation"
                                 : "Fixture Trader returned two late fills to periodic reconciliation");
                std::fflush(stdout);
                spi_->OnRspQryTrade(&queried_open_, nullptr, id, false);
                spi_->OnRspQryTrade(&second, nullptr, id, !closed);
                if (closed) {
                    auto close_short = periodic_close_trade_;
                    std::strcpy(close_short.OrderRef, "30");
                    std::strcpy(close_short.OrderSysID, "   126");
                    std::strcpy(close_short.TradeID, "76");
                    close_short.Direction = THOST_FTDC_D_Buy;
                    spi_->OnRspQryTrade(&periodic_close_trade_, nullptr, id, false);
                    spi_->OnRspQryTrade(&close_short, nullptr, id, true);
                }
                return 0;
            }
            if (queued_cancel && !query_cancel_ready_.load()) return -98;
            std::puts("Fixture Trader returned late fill through the independent query");
            std::fflush(stdout);
            spi_->OnRspQryTrade(&queried_open_, nullptr, id, true);
            return 0;
        }
        if (std::getenv("CTP_FIXTURE_RUNTIME_ORDER_FILE")) {
            if (runtime_initial_trade_seen_ || !runtime_initial_order_seen_) {
                std::puts("ERROR: unexpected runtime trade query");
                std::fflush(stdout);
                return -98;
            }
            if (std::strcmp(request->BrokerID, "0000") != 0 ||
                std::strcmp(request->InvestorID, "investor") != 0) return -1;
            runtime_initial_trade_seen_ = true;
            std::puts("Fixture Trader initial trade coverage completed");
            std::fflush(stdout);
            spi_->OnRspQryTrade(nullptr, nullptr, id, true);
            return 0;
        }
        if (std::getenv("CTP_FIXTURE_PENDING_ORDER_FILE")) {
            std::puts("ERROR: startup abort advanced beyond incomplete order query");
            std::fflush(stdout);
            return -98;
        }
        if (physical_refresh()) {
            std::puts("Fixture Trader physical scenario trade history query");
            std::fflush(stdout);
        }
        if (std::strcmp(request->BrokerID, "0000") != 0 ||
            std::strcmp(request->InvestorID, fixture_investor_id()) != 0) return -1;
        if (public_mass()) {
            if (const char* recovery = std::getenv("CTP_FIXTURE_CANCELED_RECOVERY");
                recovery && std::strcmp(recovery, "missing-trade") == 0) {
                std::puts("Fixture Trader omitted the trade for the filled order");
                std::fflush(stdout);
                spi_->OnRspQryTrade(nullptr, nullptr, id, true);
                return 0;
            }
            if (scoped_mass_fixture()) {
                auto other = queried_open_;
                std::strcpy(other.InstrumentID, "hc2701");
                std::strcpy(other.OrderRef, "29");
                std::strcpy(other.OrderSysID, "   125");
                std::strcpy(other.TradeID, "75");
                spi_->OnRspQryTrade(&other, nullptr, id, false);
                std::puts("Fixture Trader provided a second startup trade without a rate");
                std::fflush(stdout);
            }
            spi_->OnRspQryTrade(&queried_open_, nullptr, id, true);
            return 0;
        }
        if (scoped_submit_fixture()) {
            auto other = private_trade_row();
            std::strcpy(other.InstrumentID, "hc2701");
            std::strcpy(other.OrderRef, scoped_bad_ref() ? "BAD" : "105");
            std::strcpy(other.OrderSysID, "   125");
            spi_->OnRspQryTrade(&other, nullptr, id, false);
            std::puts("Fixture Trader provided a second startup trade without a rate");
        }
        for (const auto& trade : trades()) {
            auto row = trade_row(trade);
            spi_->OnRspQryTrade(&row, nullptr, id, false);
            if (recovery_fault_ == RecoveryFault::PrivateTrade) {
                spi_->OnRtnTrade(&row);
            }
        }
        if (const int quantity = gap_quantity()) {
            auto row = recovered_trade_row();
            row.Volume = quantity;
            spi_->OnRspQryTrade(&row, nullptr, id, false);
        }
        if (covered_recovery()) {
            auto seed = recovered_trade_row();
            if (close_working_recovery()) {
                std::strcpy(seed.ExchangeID, fee_market());
                std::strcpy(seed.InstrumentID, fee_symbol());
            }
            spi_->OnRspQryTrade(&seed, nullptr, id, false);
            if (recovered_close_fill() && recovered_close_filled_.load()) {
                auto close = recovered_close_trade();
                spi_->OnRspQryTrade(&close, nullptr, id, false);
            } else if (close_count_ == 2) spi_->OnRspQryTrade(&close_trades_[0], nullptr, id, false);
        }
        if (rollover_recovery() && close_count_ == 2) {
            spi_->OnRspQryTrade(&close_trades_[0], nullptr, id, false);
        }
        if (worker_close() || split_reducing()) {
            auto seed = private_trade_row();
            seed.Volume = split_reducing() ? 1 : 2;
            spi_->OnRspQryTrade(&seed, nullptr, id, false);
            for (int i = 0; i < close_count_; ++i) spi_->OnRspQryTrade(&close_trades_[i], nullptr, id, false);
        }
        spi_->OnRspQryTrade(nullptr, nullptr, id, true);
        return 0;
    }
    int ReqSettlementInfoConfirm(CThostFtdcSettlementInfoConfirmField*, int) override {
        std::puts("Fixture Trader entered ReqSettlementInfoConfirm");
        std::fflush(stdout);
        return -1;
    }
    int ReqOrderInsert(CThostFtdcInputOrderField* request, int id) override {
        std::puts("Fixture Trader entered ReqOrderInsert");
        std::fflush(stdout);
        if (lifecycle_fixture()) return lifecycle_insert(request, id);
        if (const char* identity_dir = std::getenv("CTP_FIXTURE_IDENTITY_DIR")) {
            std::error_code error;
            auto filename = std::string("intent.20261201.7.-42.") + request->OrderRef + ".json";
            if (!std::filesystem::is_regular_file(std::filesystem::path(identity_dir) / filename, error)) {
                std::puts("ERROR: fixture received order before durable native identity");
                std::fflush(stdout);
                return -97;
            }
        }
        if (close_working_recovery()) {
            std::puts("ERROR: recovered working-close scenario received an insert");
            std::fflush(stdout);
            return -98;
        }
        if (worker_close() || split_reducing()) return worker_close_insert(request, id);
        const char* scenario = std::getenv("CTP_FIXTURE_SEND_SCENARIO");
        if (scenario && std::strcmp(scenario, "r2-close-yesterday-empty") == 0 && close_count_ != 0) {
            std::puts("ERROR: yesterday close reached native SDK without inventory");
            std::fflush(stdout);
            return -98;
        }
        if (scenario && (std::strcmp(scenario, "r1-fill") == 0 ||
                         std::strcmp(scenario, "r2-close-yesterday-empty") == 0 ||
                         std::strcmp(scenario, "r2-availability") == 0 ||
                         std::strcmp(scenario, "r3-seed") == 0 || covered_recovery() || rollover_recovery())) return r1_fill_insert(request, id);
        if (!scenario) {
            std::puts("ERROR: unexpected fixture order insert");
            std::fflush(stdout);
            return -99;
        }
        const bool immediate_ioc = std::strncmp(scenario, "e3-ioc-", 7) == 0;
        const bool immediate_fok = std::strncmp(scenario, "e3-fok-", 7) == 0;
        const bool immediate = immediate_ioc || immediate_fok;
        if (inserted_ || id <= 2 || id != request->RequestID ||
            std::strcmp(request->BrokerID, "0000") != 0 ||
            std::strcmp(request->UserID, "fixture") != 0 ||
            std::strcmp(request->InvestorID, "investor") != 0 ||
            std::strcmp(request->AccountID, "funds") != 0 ||
            std::strcmp(request->CurrencyID, "CNY") != 0 ||
            std::strcmp(request->InstrumentID, "rb2701") != 0 ||
            std::strcmp(request->ExchangeID, "SHFE") != 0 ||
            std::strcmp(request->OrderRef, "101") != 0 ||
            request->Direction != THOST_FTDC_D_Buy ||
            request->CombOffsetFlag[0] != THOST_FTDC_OF_Open ||
            request->CombHedgeFlag[0] != THOST_FTDC_HF_Speculation ||
            request->OrderPriceType != THOST_FTDC_OPT_LimitPrice ||
            request->TimeCondition != (immediate ? THOST_FTDC_TC_IOC : THOST_FTDC_TC_GFD) ||
            request->VolumeCondition != (immediate_fok ? THOST_FTDC_VC_CV : THOST_FTDC_VC_AV) ||
            request->ContingentCondition != THOST_FTDC_CC_Immediately ||
            request->ForceCloseReason != THOST_FTDC_FCC_NotForceClose ||
            request->LimitPrice != 3100 ||
            request->VolumeTotalOriginal != (immediate || std::strcmp(scenario, "r1-partial") == 0 ? 2 : 1)) return -98;
        inserted_ = true;
        insert_id_ = id;
        std::puts("Fixture Trader received one order insert");
        std::fflush(stdout);
        if (std::strcmp(scenario, "r1-takeover") == 0) std::_Exit(73);
        if (std::strcmp(scenario, "insert-unknown-no-reply") == 0) return -1;
        if (std::strcmp(scenario, "insert-error") == 0) {
            CThostFtdcRspInfoField info{};
            info.ErrorID = 31;
            spi_->OnErrRtnOrderInsert(request, &info);
            return 0;
        }
        CThostFtdcRspInfoField info{};
        if (std::strcmp(scenario, "insert-conflicting-reply") == 0) {
            // A different response argument ID cannot become the original
            // attempt simply because the payload has a matching OrderRef.
            spi_->OnRspOrderInsert(request, &info, id + 1, true);
        } else if (std::strcmp(scenario, "insert-accepted-no-response") != 0
                   && std::strcmp(scenario, "insert-unknown-query") != 0) {
            spi_->OnRspOrderInsert(request, &info, id, true);
        }
        auto& row = active_order_;
        std::strcpy(row.BrokerID, request->BrokerID);
        std::strcpy(row.InvestorID, request->InvestorID);
        std::strcpy(row.UserID, request->UserID);
        std::strcpy(row.AccountID, request->AccountID);
        std::strcpy(row.CurrencyID, request->CurrencyID);
        std::strcpy(row.InstrumentID, request->InstrumentID);
        std::strcpy(row.ExchangeID, request->ExchangeID);
        std::strcpy(row.OrderRef, request->OrderRef);
        std::strcpy(row.OrderSysID, "     42");
        std::strcpy(row.TradingDay, "20261201");
        std::strcpy(row.InsertDate, "20261201");
        std::strcpy(row.InsertTime, "09:00:00");
        row.FrontID = 7;
        row.SessionID = -42;
        row.OrderStatus = THOST_FTDC_OST_NoTradeQueueing;
        row.OrderSubmitStatus = THOST_FTDC_OSS_Accepted;
        row.Direction = request->Direction;
        row.OrderPriceType = request->OrderPriceType;
        row.TimeCondition = request->TimeCondition;
        row.VolumeCondition = request->VolumeCondition;
        row.ContingentCondition = request->ContingentCondition;
        row.ForceCloseReason = request->ForceCloseReason;
        std::memcpy(row.CombOffsetFlag, request->CombOffsetFlag, sizeof(row.CombOffsetFlag));
        std::memcpy(row.CombHedgeFlag, request->CombHedgeFlag, sizeof(row.CombHedgeFlag));
        row.LimitPrice = request->LimitPrice;
        row.VolumeTotalOriginal = request->VolumeTotalOriginal;
        row.VolumeTotal = request->VolumeTotalOriginal;
        if (std::strcmp(scenario, "insert-rejected") == 0) {
            row.OrderSysID[0] = '\0';
            row.OrderStatus = THOST_FTDC_OST_Canceled;
            row.OrderSubmitStatus = THOST_FTDC_OSS_InsertRejected;
        }
        if (std::strcmp(scenario, "insert-unknown-query") == 0) {
            // Native action happened, but neither reply nor SPI order reached
            // the adapter. Only the scoped query can resolve this ambiguity.
            return -1;
        }
        if (immediate) {
            const int traded = std::strcmp(scenario + 7, "full") == 0 ? 2 :
                std::strcmp(scenario + 7, "partial") == 0 ? 1 : 0;
            row.VolumeTraded = traded;
            row.VolumeTotal = 0;
            row.OrderStatus = traded == 2 ? THOST_FTDC_OST_AllTraded :
                traded == 1 ? THOST_FTDC_OST_PartTradedNotQueueing : THOST_FTDC_OST_NoTradeNotQueueing;
            std::puts("Fixture Trader native immediate limit outcome");
            std::fflush(stdout);
            // Send the terminal order before fills to exercise delayed native
            // trade evidence and duplicate suppression. No client cancel.
            spi_->OnRtnOrder(&row);
            if (traded) {
                auto trade = private_trade_row();
                std::strcpy(trade.OrderRef, row.OrderRef);
                std::strcpy(trade.OrderSysID, row.OrderSysID);
                std::strcpy(trade.TradeID, "75");
                trade.Volume = traded;
                spi_->OnRtnTrade(&trade);
                spi_->OnRtnTrade(&trade);
            }
            spi_->OnRtnOrder(&row);
            return 0;
        }
        spi_->OnRtnOrder(&row);
        return std::strcmp(scenario, "insert-unknown-accepted") == 0 ? -1 : 0;
    }

    int ReqOrderAction(CThostFtdcInputOrderActionField* request, int id) override {
        std::puts("Fixture Trader entered ReqOrderAction");
        std::fflush(stdout);
        const char* scenario = std::getenv("CTP_FIXTURE_SEND_SCENARIO");
        if (scenario && std::strcmp(scenario, "e9-external-close-cancel") == 0) {
            if (canceled_ || id != request->RequestID || request->OrderActionRef != id ||
                request->ActionFlag != THOST_FTDC_AF_Delete || request->FrontID != active_order_.FrontID ||
                request->SessionID != active_order_.SessionID || std::strcmp(request->OrderRef, active_order_.OrderRef) ||
                std::strcmp(request->OrderSysID, active_order_.OrderSysID) ||
                std::strcmp(request->ExchangeID, fee_market()) || std::strcmp(request->InstrumentID, fee_symbol()) ||
                active_order_.OrderStatus != THOST_FTDC_OST_NoTradeQueueing ||
                std::strcmp(request->BrokerID, "0000") || std::strcmp(request->InvestorID, "investor")) return -98;
            canceled_ = true;
            std::puts("Fixture Trader received one order action");
            active_order_.OrderStatus = THOST_FTDC_OST_Canceled;
            std::strcpy(active_order_.CancelTime, "09:01:00");
            spi_->OnRtnOrder(&active_order_);
            spi_->OnRtnOrder(&active_order_);
            return 0;
        }
        if (lifecycle_fixture()) {
            if (close_count_ != 3 || id != request->RequestID || request->OrderActionRef != id ||
                request->ActionFlag != THOST_FTDC_AF_Delete || request->FrontID != active_order_.FrontID ||
                request->SessionID != active_order_.SessionID || std::strcmp(request->OrderRef, active_order_.OrderRef) ||
                std::strcmp(request->OrderSysID, active_order_.OrderSysID) ||
                std::strcmp(request->ExchangeID, fee_market()) || std::strcmp(request->InstrumentID, fee_symbol()) ||
                active_order_.OrderStatus != THOST_FTDC_OST_NoTradeQueueing) return -98;
            std::puts("Fixture Trader received one order action");
            active_order_.OrderStatus = THOST_FTDC_OST_Canceled;
            std::strcpy(active_order_.CancelTime, "09:01:00");
            spi_->OnRtnOrder(&active_order_);
            spi_->OnRtnOrder(&active_order_);
            return 0;
        }
        if (multi_cancel_fixture()) {
            int target = -1;
            for (int i = 0; i < 3; ++i) {
                const auto row = multi_cancel_row(i);
                if (std::strcmp(request->OrderSysID, row.OrderSysID) == 0 &&
                    std::strcmp(request->OrderRef, row.OrderRef) == 0) target = i;
            }
            if (target < 0 || target == 2 || multi_canceled_[target] || id <= multi_action_id_ ||
                id != request->RequestID || id != request->OrderActionRef ||
                request->ActionFlag != THOST_FTDC_AF_Delete || request->FrontID != 7 || request->SessionID != -43 ||
                std::strcmp(request->BrokerID, "0000") != 0 ||
                std::strcmp(request->InvestorID, "investor") != 0 ||
                std::strcmp(request->UserID, "fixture") != 0 ||
                std::strcmp(request->InstrumentID, "rb2701") != 0 ||
                std::strcmp(request->ExchangeID, "SHFE") != 0) {
                std::puts("ERROR: invalid or duplicate multi cancellation selector");
                std::fflush(stdout);
                return -98;
            }
            multi_action_id_ = id;
            std::puts("Fixture Trader received one order action");
            std::printf("Fixture Trader multi cancellation target %d\n", target);
            std::fflush(stdout);
            CThostFtdcRspInfoField info{};
            if (std::strcmp(scenario, "batch-cancel-rejected") == 0) {
                if (target == 0) {
                    rejected_action_ = *request;
                    info.ErrorID = 32;
                    spi_->OnRspOrderAction(request, &info, id, true);
                    return 0;
                }
                CThostFtdcRspInfoField rejected{};
                rejected.ErrorID = 32;
                spi_->OnRspOrderAction(&rejected_action_, &rejected, rejected_action_.RequestID, true);
                std::puts("Fixture Trader duplicate first batch rejection during second action");
            } else if (std::strcmp(scenario, "batch-cancel-late") == 0) {
                if (target == 0) return -1;
                multi_canceled_[0] = true;
                auto late = multi_cancel_row(0);
                spi_->OnRtnOrder(&late);
                spi_->OnRtnOrder(&late);
                std::puts("Fixture Trader late first batch cancellation during second action");
            }
            multi_canceled_[target] = true;
            spi_->OnRspOrderAction(request, &info, id, true);
            auto row = multi_cancel_row(target);
            spi_->OnRtnOrder(&row);
            if (std::strcmp(scenario, "batch-cancel-rejected") == 0 || std::strcmp(scenario, "batch-cancel-late") == 0) {
                spi_->OnRtnOrder(&row);
            }
            std::fflush(stdout);
            return 0;
        }
        if (!scenario || (!inserted_ && !working_recovery() && !close_working_recovery()) || canceled_ || id <= insert_id_ ||
            id != request->RequestID || id != request->OrderActionRef ||
            request->ActionFlag != THOST_FTDC_AF_Delete ||
            request->FrontID != 7 || request->SessionID != ((working_recovery() || close_working_recovery()) ? -43 : -42) ||
            std::strcmp(request->BrokerID, "0000") != 0 ||
            std::strcmp(request->InvestorID, "investor") != 0 ||
            std::strcmp(request->UserID, "fixture") != 0 ||
            std::strcmp(request->InstrumentID, close_working_recovery() ? fee_symbol() : "rb2701") != 0 ||
            std::strcmp(request->ExchangeID, close_working_recovery() ? fee_market() : "SHFE") != 0 ||
            std::strcmp(request->OrderRef, close_working_recovery() ? "102" : "101") != 0 ||
            std::strcmp(request->OrderSysID, close_working_recovery() ? "     43" : "     42") != 0) return -98;
        canceled_ = true; // attempted, not proof of venue cancellation
        std::puts("Fixture Trader received one order action");
        std::fflush(stdout);
        if (std::strcmp(scenario, "cancel-unknown") == 0) return -1;
        CThostFtdcRspInfoField info{};
        if (std::strcmp(scenario, "cancel-error") == 0) {
            info.ErrorID = 32;
            spi_->OnRspOrderAction(request, &info, id, true);
            return 0;
        }
        if (std::strcmp(scenario, "cancel-retry") == 0 || std::strcmp(scenario, "external-cancel-retry") == 0) {
            if (rejected_action_.RequestID == 0) {
                rejected_action_ = *request;
                canceled_ = false; // definite rejection leaves the order working
                info.ErrorID = 32;
                spi_->OnRspOrderAction(request, &info, id, true);
                return 0;
            }
            if (id <= rejected_action_.RequestID) return -98;
            // Deliver an old duplicate after the second action is registered.
            CThostFtdcRspInfoField old_info{};
            old_info.ErrorID = 32;
            spi_->OnRspOrderAction(&rejected_action_, &old_info, rejected_action_.RequestID, true);
            std::puts("Fixture Trader replayed first cancel rejection during second action");
            std::fflush(stdout);
        }
        spi_->OnRspOrderAction(request, &info, id, true);
        active_order_.OrderStatus = THOST_FTDC_OST_Canceled;
        std::strcpy(active_order_.CancelTime, "09:01:00");
        if (std::strcmp(scenario, "r1-partial") == 0) {
            active_order_.VolumeTraded = 1;
            active_order_.VolumeTotal = 1;
            spi_->OnRtnOrder(&active_order_);
            auto trade = private_trade_row();
            std::strcpy(trade.OrderRef, active_order_.OrderRef);
            std::strcpy(trade.OrderSysID, active_order_.OrderSysID);
            std::strcpy(trade.TradeID, "75");
            spi_->OnRtnTrade(&trade);
            spi_->OnRtnTrade(&trade);
            info.ErrorID = 32;
            spi_->OnRspOrderAction(request, &info, id, true);
            return 0;
        }
        spi_->OnRtnOrder(&active_order_);
        if (close_working_recovery()) spi_->OnRtnOrder(&active_order_);
        return 0;
    }
#include "ctp-unimplemented.inc"

private:
    static bool lifecycle_fixture() {
        const auto* scenario = std::getenv("CTP_FIXTURE_SEND_SCENARIO");
        return scenario && (!std::strcmp(scenario, "e4-limit-day") ||
            !std::strcmp(scenario, "e4-limit-ioc") || !std::strcmp(scenario, "e4-limit-fok") ||
            std::strncmp(scenario, "e5-market-", 10) == 0 ||
            !std::strcmp(scenario, "e5-list") || !std::strcmp(scenario, "e5-list-open") ||
            !std::strcmp(scenario, "e5-list-reject") || !std::strcmp(scenario, "e5-list-mixed") ||
            !std::strcmp(scenario, "e6-hedging") || !std::strcmp(scenario, "e6-netting") ||
            std::strncmp(scenario, "e6-hedging-implicit", 19) == 0 ||
            std::strncmp(scenario, "e8-release-", 11) == 0);
    }

    int lifecycle_insert(CThostFtdcInputOrderField* request, int id) {
        const int index = close_count_;
        const auto* scenario = std::getenv("CTP_FIXTURE_SEND_SCENARIO");
        const bool list_reject = !std::strcmp(scenario, "e5-list-reject");
        const bool list_mixed = !std::strcmp(scenario, "e5-list-mixed");
        const bool list_open = list_reject || list_mixed || !std::strcmp(scenario, "e5-list-open");
        const bool partial = std::strstr(scenario, "-partial") != nullptr;
        const bool empty = std::strstr(scenario, "-empty") != nullptr;
        const bool release = std::strncmp(scenario, "e8-release-", 11) == 0;
        const bool release_seed = !std::strcmp(scenario, "e8-release-seed");
        const bool release_close = !std::strcmp(scenario, "e8-release-close");
        const bool single = partial || empty || (release && !release_close);
        const bool position_lifecycle = std::strncmp(scenario, "e6-", 3) == 0;
        const bool opening = release_close ? index == 0 : index < 2 || (position_lifecycle && index == 4);
        const bool buying = release_close ? index == 0 : index < 2 || (position_lifecycle && index == 5);
        const bool resting = release_seed || (!single && !list_open && index == 2);
        const bool market = !resting && (std::strncmp(scenario, "e5-market-", 10) == 0 || !std::strcmp(scenario, "e8-release-market"));
        const auto price_type = !market ? THOST_FTDC_OPT_LimitPrice
            : (std::strncmp(scenario, "e5-market-one", 13) == 0 || (release && !std::strcmp(fee_market(), "CFFEX"))) ? THOST_FTDC_OPT_BestPrice
            : std::strncmp(scenario, "e5-market-five", 14) == 0 ? THOST_FTDC_OPT_FiveLevelPrice
            : THOST_FTDC_OPT_AnyPrice;
        const bool immediate = !resting && !position_lifecycle && std::strcmp(scenario, "e4-limit-day");
        const auto time = immediate ? THOST_FTDC_TC_IOC : THOST_FTDC_TC_GFD;
        const bool fok = !std::strcmp(scenario, "e4-limit-fok") ||
            std::strncmp(scenario, "e5-market-fok", 13) == 0 || (list_open && index == 1);
        const auto volume = immediate && fok ? THOST_FTDC_VC_CV : THOST_FTDC_VC_AV;
        const auto offset = opening ? THOST_FTDC_OF_Open : generic_fee_close() ? THOST_FTDC_OF_Close : THOST_FTDC_OF_CloseToday;
        const int quantity = (single && !release) || index == 3 ? 2 : 1;
        const int traded = resting || empty ? 0 : partial ? 1 : quantity;
        const auto market_id = list_mixed && index == 1 ? "DCE" : fee_market();
        const auto symbol = list_mixed && index == 1 ? "m2701" : fee_symbol();
        if (index >= (single ? 1 : list_open || release_close ? 2 : position_lifecycle ? 6 : 4) || id <= insert_id_ || id != request->RequestID ||
            std::strcmp(request->BrokerID, "0000") || std::strcmp(request->InvestorID, "investor") ||
            std::strcmp(request->AccountID, "funds") || std::strcmp(request->ExchangeID, market_id) ||
            std::strcmp(request->InstrumentID, symbol) ||
            std::strcmp(request->OrderRef, std::to_string(101 + index).c_str()) ||
            request->Direction != (buying ? THOST_FTDC_D_Buy : THOST_FTDC_D_Sell) ||
            request->CombOffsetFlag[0] != offset || request->CombHedgeFlag[0] != THOST_FTDC_HF_Speculation ||
            request->OrderPriceType != price_type || request->TimeCondition != time ||
            request->VolumeCondition != volume || request->VolumeTotalOriginal != quantity || request->LimitPrice != (market ? 0 : 3100))
            return -98;
        ++close_count_;
        insert_id_ = id;
        char system[21];
        std::snprintf(system, sizeof(system), "     %d", 42 + index);
        auto order = private_order_row(false, !resting, request->OrderRef, system);
        std::strcpy(order.ExchangeID, request->ExchangeID);
        std::strcpy(order.InstrumentID, request->InstrumentID);
        order.Direction = request->Direction;
        order.CombOffsetFlag[0] = offset;
        order.TimeCondition = time;
        order.VolumeCondition = volume;
        order.OrderPriceType = price_type;
        order.LimitPrice = request->LimitPrice;
        order.VolumeTotalOriginal = quantity;
        order.VolumeTraded = traded;
        order.VolumeTotal = resting ? quantity : 0;
        if (partial || empty) order.OrderStatus = partial ? THOST_FTDC_OST_PartTradedNotQueueing
            : THOST_FTDC_OST_NoTradeNotQueueing;
        const char* insert_times[] = {"09:02:00", "09:03:00", "09:04:00"};
        if (index >= 3) std::strcpy(order.InsertTime, insert_times[index - 3]);
        std::puts("Fixture Trader received one order insert");
        std::fflush(stdout);
        if (list_reject && index == 1) {
            CThostFtdcRspInfoField info{};
            info.ErrorID = 31;
            spi_->OnErrRtnOrderInsert(request, &info);
            return 0;
        }
        if (resting) {
            active_order_ = order;
            spi_->OnRtnOrder(&active_order_);
            return 0;
        }
        if (single) spi_->OnRtnOrder(&order);
        if (empty) {
            spi_->OnRtnOrder(&order);
            return 0;
        }
        auto trade = private_trade_row();
        std::strcpy(trade.ExchangeID, order.ExchangeID);
        std::strcpy(trade.InstrumentID, order.InstrumentID);
        std::strcpy(trade.OrderRef, order.OrderRef);
        std::strcpy(trade.OrderSysID, order.OrderSysID);
        std::snprintf(trade.TradeID, sizeof(trade.TradeID), "%d", 75 + index);
        trade.Direction = order.Direction;
        trade.OffsetFlag = offset;
        trade.Volume = traded;
        const char* trade_times[] = {"09:02:01", "09:03:01", "09:04:01"};
        if (index >= 3) std::strcpy(trade.TradeTime, trade_times[index - 3]);
        spi_->OnRtnTrade(&trade);
        spi_->OnRtnOrder(&order);
        spi_->OnRtnOrder(&order);
        spi_->OnRtnTrade(&trade);
        return 0;
    }

    static const char* fee_market() {
        const auto market = std::getenv("CTP_FIXTURE_FEE_MARKET");
        return market ? market : "SHFE";
    }

    static const char* fee_symbol() {
        const auto symbol = std::getenv("CTP_FIXTURE_FEE_SYMBOL");
        return symbol ? symbol : "rb2701";
    }

    static bool generic_fee_close() {
        return std::strcmp(fee_market(), "SHFE") != 0 && std::strcmp(fee_market(), "INE") != 0;
    }

    static bool public_mass() {
        const auto scenario = std::getenv("CTP_FIXTURE_SEND_SCENARIO");
        return scenario && (std::strcmp(scenario, "public-mass") == 0 ||
                            std::strcmp(scenario, "public-replay") == 0);
    }

    static bool scoped_submit_fixture() {
        const auto scope = std::getenv("CTP_FIXTURE_MASS_SCOPE");
        return scope && (std::strcmp(scope, "funded-submit") == 0 || std::strcmp(scope, "funded-bad-ref") == 0);
    }

    static bool scoped_bad_ref() {
        const auto scope = std::getenv("CTP_FIXTURE_MASS_SCOPE");
        return scope && std::strcmp(scope, "funded-bad-ref") == 0;
    }

    static bool scoped_mass_fixture() {
        return public_mass() && std::getenv("CTP_FIXTURE_MASS_SCOPE") != nullptr;
    }

    static std::time_t wall_second() {
        // Use the same high-resolution wall-clock domain as Rust SystemTime.
        // libc time() can lag clock_gettime near a second boundary.
        return static_cast<std::time_t>(std::chrono::duration_cast<std::chrono::seconds>(
            std::chrono::system_clock::now().time_since_epoch()).count());
    }

    std::time_t stamp_current(CThostFtdcOrderField& order, CThostFtdcTradeField& trade) {
        std::snprintf(order.ExchangeID, sizeof(order.ExchangeID), "%s", fee_market());
        std::snprintf(order.InstrumentID, sizeof(order.InstrumentID), "%s", fee_symbol());
        std::strcpy(trade.ExchangeID, order.ExchangeID);
        std::strcpy(trade.InstrumentID, order.InstrumentID);
        // Wire times have only second precision. A fresh simulated fill must
        // have a whole-second timestamp strictly after the rate callback.
        // Recheck the clock after waiting; do not fabricate future timestamps.
        const auto observed = commission_receipt_second_.load();
        auto second = wall_second();
        while (second <= observed) {
            std::this_thread::sleep_until(std::chrono::system_clock::from_time_t(observed + 1));
            second = wall_second();
        }
        const auto now = second + 8 * 3600;
        std::tm local{};
        gmtime_r(&now, &local);
        std::strftime(trade.TradeDate, sizeof(trade.TradeDate), "%Y%m%d", &local);
        std::strftime(trade.TradeTime, sizeof(trade.TradeTime), "%H:%M:%S", &local);
        std::strcpy(trade.TradingDay, std::getenv("CTP_FIXTURE_LOGIN_DAY"));
        std::strcpy(order.TradingDay, trade.TradingDay);
        std::strcpy(order.InsertDate, trade.TradeDate);
        std::strcpy(order.InsertTime, trade.TradeTime);
        return second;
    }

    CThostFtdcTradeField queried_open_{};
    std::atomic_bool query_cancel_ready_{false};
    CThostFtdcTradeField periodic_close_trade_{};
    bool runtime_canceled_fill_startup_queried_ = false;
    bool multi_canceled_[3]{};
    int multi_action_id_ = 0;

    static bool multi_cancel_fixture() {
        const char* scenario = std::getenv("CTP_FIXTURE_SEND_SCENARIO");
        return scenario && (std::strcmp(scenario, "batch-cancel") == 0 || std::strcmp(scenario, "cancel-all") == 0
            || std::strcmp(scenario, "modify-denied") == 0 || std::strcmp(scenario, "batch-modify-denied") == 0
            || std::strcmp(scenario, "cancel-denied") == 0 || std::strcmp(scenario, "batch-cancel-denied") == 0
            || std::strcmp(scenario, "batch-cancel-rejected") == 0 || std::strcmp(scenario, "batch-cancel-late") == 0);
    }

    CThostFtdcOrderField multi_cancel_row(int i) const {
        const char* refs[] = {"101", "102", "103"};
        const char* ids[] = {"     42", "     43", "     44"};
        auto row = private_order_row(multi_canceled_[i], false, refs[i], ids[i]);
        row.SessionID = -43;
        if (i == 2) row.Direction = THOST_FTDC_D_Sell;
        return row;
    }

    bool inserted_ = false;
    bool canceled_ = false;
    CThostFtdcInputOrderActionField rejected_action_{};
    int insert_id_ = 0;
    unsigned refresh_order_queries_ = 0;
    unsigned position_queries_ = 0;
    CThostFtdcOrderField active_order_{};
    int close_count_ = (covered_recovery() || rollover_recovery()) ? 1 : 0;
    CThostFtdcOrderField close_orders_[2]{};
    CThostFtdcTradeField close_trades_[2]{};

    static bool working_recovery() {
        const char* scenario = std::getenv("CTP_FIXTURE_SEND_SCENARIO");
        return scenario && (std::strcmp(scenario, "r3-working") == 0 || std::strcmp(scenario, "external-cancel-retry") == 0);
    }

    std::atomic<bool> recovered_close_filled_{false};

    static bool recovered_close_fill() {
        const char* scenario = std::getenv("CTP_FIXTURE_SEND_SCENARIO");
        return scenario && std::strcmp(scenario, "r3-recovered-close-fill") == 0;
    }

    static CThostFtdcOrderField recovered_close_order(bool filled) {
        auto row = private_order_row(false, filled, "102", "     43");
        row.SessionID = -43;
        row.Direction = THOST_FTDC_D_Sell;
        row.CombOffsetFlag[0] = THOST_FTDC_OF_CloseToday;
        std::strcpy(row.InsertTime, "09:01:00");
        return row;
    }

    static CThostFtdcTradeField recovered_close_trade() {
        auto row = recovered_trade_row();
        std::strcpy(row.OrderRef, "102");
        std::strcpy(row.OrderSysID, "     43");
        std::strcpy(row.TradeID, "76");
        std::strcpy(row.TradeTime, "09:01:01");
        row.Direction = THOST_FTDC_D_Sell;
        row.OffsetFlag = THOST_FTDC_OF_CloseToday;
        return row;
    }

    static bool close_working_recovery() {
        const char* scenario = std::getenv("CTP_FIXTURE_SEND_SCENARIO");
        return recovered_close_fill() || (scenario && (std::strcmp(scenario, "r3-close-working") == 0 ||
                            std::strcmp(scenario, "e6-hedging-recovery") == 0 ||
                            std::strcmp(scenario, "e6-netting-recovery") == 0 ||
                            std::strcmp(scenario, "r3-close-offset-conflict") == 0));
    }

    static bool rollover_recovery() {
        const char* scenario = std::getenv("CTP_FIXTURE_SEND_SCENARIO");
        return scenario && std::strcmp(scenario, "r4-rollover") == 0;
    }

    static bool lifecycle_reopened() {
        const char* marker = std::getenv("CTP_FIXTURE_LIFECYCLE_PHASE_FILE");
        return marker && std::filesystem::exists(marker);
    }

    static int gap_quantity() {
        const char* scenario = std::getenv("CTP_FIXTURE_EXPLICIT_RECONCILIATION");
        if (!scenario || !lifecycle_reopened()) return 0;
        if (std::strcmp(scenario, "partial") == 0) return 1;
        return std::strcmp(scenario, "full") == 0 ? 2 : 0;
    }

    static bool lifecycle_next_day() {
        return lifecycle_reopened() && std::getenv("CTP_FIXTURE_LIFECYCLE_NEXT_DAY") != nullptr;
    }

    static bool prior_active_observation() {
        const char* scenario = std::getenv("CTP_FIXTURE_SEND_SCENARIO");
        return scenario && std::strcmp(scenario, "r4-prior-active-observe") == 0;
    }

    static bool new_day_recovery() {
        const char* scenario = std::getenv("CTP_FIXTURE_SEND_SCENARIO");
        return rollover_recovery() || prior_active_observation()
            || (scenario && std::strcmp(scenario, "r4-prior-active-conflict") == 0);
    }

    static bool physical_refresh() {
        const char* scenario = std::getenv("CTP_FIXTURE_SEND_SCENARIO");
        return scenario && std::strcmp(scenario, "r3-physical-refresh") == 0;
    }

    static bool covered_recovery() {
        const char* scenario = std::getenv("CTP_FIXTURE_SEND_SCENARIO");
        return close_working_recovery() || physical_refresh() || (scenario && std::strcmp(scenario, "r3-covered") == 0);
    }

    static CThostFtdcTradeField recovered_trade_row() {
        auto row = private_trade_row();
        std::strcpy(row.OrderRef, "101");
        std::strcpy(row.OrderSysID, "     42");
        std::strcpy(row.TradeID, "75");
        return row;
    }

    static bool split_reducing() {
        const auto* scenario = std::getenv("CTP_FIXTURE_SEND_SCENARIO");
        return scenario && (std::strcmp(scenario, "e2-split-reducing") == 0 ||
            std::strcmp(scenario, "e3-split-reducing") == 0);
    }

    static bool worker_close() {
        const char* scenario = std::getenv("CTP_FIXTURE_SEND_SCENARIO");
        return scenario && (std::strcmp(scenario, "private-worker-close") == 0 ||
                            std::strcmp(scenario, "private-worker-close-core-conflict") == 0 ||
                            std::strcmp(scenario, "private-worker-close-dispatched-conflict") == 0);
    }

    std::atomic<std::time_t> commission_receipt_second_{0};

    int r1_fill_insert(CThostFtdcInputOrderField* request, int id) {
        if (physical_refresh() && position_queries_ < 2) {
            std::puts("ERROR: close reached SDK before physical revalidation");
            std::fflush(stdout);
            return -98;
        }
        const bool first = close_count_ == 0;
        const char* expected_ref = scoped_submit_fixture() ? (first ? "106" : "107")
            : (first || rollover_recovery()) ? "101" : "102";
        if (close_count_ >= 2 || id <= insert_id_ || request->RequestID != id ||
            std::strcmp(request->BrokerID, "0000") != 0 ||
            std::strcmp(request->InvestorID, "investor") != 0 ||
            std::strcmp(request->AccountID, "funds") != 0 ||
            std::strcmp(request->ExchangeID, "SHFE") != 0 ||
            std::strcmp(request->InstrumentID, "rb2701") != 0 ||
            std::strcmp(request->OrderRef, expected_ref) != 0 ||
            request->Direction != (first ? THOST_FTDC_D_Buy : THOST_FTDC_D_Sell) ||
            request->CombOffsetFlag[0] != (first ? THOST_FTDC_OF_Open :
                rollover_recovery() ? THOST_FTDC_OF_CloseYesterday : THOST_FTDC_OF_CloseToday) ||
            request->CombHedgeFlag[0] != THOST_FTDC_HF_Speculation ||
            request->OrderPriceType != THOST_FTDC_OPT_LimitPrice ||
            request->TimeCondition != THOST_FTDC_TC_GFD ||
            request->VolumeTotalOriginal != 1 || request->LimitPrice != 3100) return -98;
        ++close_count_;
        insert_id_ = id;
        auto order = private_order_row(false, true, request->OrderRef, first ? "     42" : "     43");
        std::strcpy(order.InsertTime, first ? "09:00:00" : "09:01:00");
        order.Direction = request->Direction;
        order.CombOffsetFlag[0] = request->CombOffsetFlag[0];
        auto trade = private_trade_row();
        std::strcpy(trade.OrderRef, request->OrderRef);
        std::strcpy(trade.OrderSysID, order.OrderSysID);
        std::strcpy(trade.TradeID, first ? "75" : "76");
        std::strcpy(trade.TradeTime, first ? "09:00:01" : "09:01:01");
        trade.Direction = request->Direction;
        trade.OffsetFlag = request->CombOffsetFlag[0];
        const auto mode = std::getenv("CTP_FIXTURE_FEE_MODE");
        if (mode && (!std::strcmp(mode, "rates")
                    || !std::strcmp(mode, "settlement-rates"))) {
            // Native wire times have second precision. The real SDK rate
            // callback must precede the simulated execution, not vice versa.
            if (!commission_receipt_second_.load()) return -98;
            stamp_current(order, trade);
        }
        if (rollover_recovery()) {
            if (std::getenv("CTP_FIXTURE_ROLLOVER_REUSE_IDS")) {
                // A distinct execution on the next Trader day may reuse the
                // previous day's raw reference, system ID and trade ID.
                // This is an adversarial fixture, not a claim about a venue.
                std::strcpy(order.OrderSysID, "     42");
                std::strcpy(trade.OrderSysID, order.OrderSysID);
                std::strcpy(trade.TradeID, "75");
                std::puts("Fixture Trader reused prior-day native system and trade IDs");
            }
            order.SessionID = -44;
            std::strcpy(order.TradingDay, "20261202");
            std::strcpy(order.InsertDate, "20261202");
            std::strcpy(trade.TradingDay, "20261202");
            std::strcpy(trade.TradeDate, "20261202");
            close_orders_[0] = order;
            close_trades_[0] = trade;
            std::puts("Fixture Trader received next-day CloseYesterday");
        }
        std::puts("Fixture Trader received one order insert");
        std::fflush(stdout);
        if (covered_recovery()) {
            close_orders_[0] = order;
            close_trades_[0] = trade;
            // Re-deliver the actual covered historical trade and order before
            // the new close. The adapter must not mutate inventory or emit a
            // second opening fill for the historical duplicate.
            auto historical_trade = recovered_trade_row();
            auto historical_order = private_order_row(false, true, "101", "     42");
            spi_->OnRtnTrade(&historical_trade);
            spi_->OnRtnOrder(&historical_order);
            std::puts("Fixture Trader replayed covered historical trade");
            std::fflush(stdout);
        }
        spi_->OnRtnTrade(&trade);
        spi_->OnRtnOrder(&order);
        spi_->OnRtnOrder(&order);
        spi_->OnRtnTrade(&trade);
        return first ? -1 : 0;
    }

    int worker_close_insert(CThostFtdcInputOrderField* request, int id) {
        const auto offset = split_reducing() && close_count_ == 1
            ? THOST_FTDC_OF_CloseYesterday : THOST_FTDC_OF_CloseToday;
        const auto* scenario = std::getenv("CTP_FIXTURE_SEND_SCENARIO");
        const bool immediate = scenario && std::strcmp(scenario, "e3-split-reducing") == 0;
        const auto time = immediate ? THOST_FTDC_TC_IOC : THOST_FTDC_TC_GFD;
        const auto volume = immediate && close_count_ == 1 ? THOST_FTDC_VC_CV : THOST_FTDC_VC_AV;
        if (close_count_ >= 2 || id <= 2 || id != request->RequestID || id <= insert_id_ ||
            std::strcmp(request->BrokerID, "0000") != 0 ||
            std::strcmp(request->UserID, "fixture") != 0 ||
            std::strcmp(request->InvestorID, "investor") != 0 ||
            std::strcmp(request->AccountID, "funds") != 0 ||
            std::strcmp(request->CurrencyID, "CNY") != 0 ||
            std::strcmp(request->InstrumentID, "rb2701") != 0 ||
            std::strcmp(request->ExchangeID, "SHFE") != 0 ||
            std::strcmp(request->OrderRef, close_count_ == 0 ? "101" : "102") != 0 ||
            request->Direction != THOST_FTDC_D_Sell ||
            request->CombOffsetFlag[0] != offset ||
            request->CombHedgeFlag[0] != THOST_FTDC_HF_Speculation ||
            request->OrderPriceType != THOST_FTDC_OPT_LimitPrice ||
            request->TimeCondition != time ||
            request->VolumeCondition != volume ||
            request->ContingentCondition != THOST_FTDC_CC_Immediately ||
            request->ForceCloseReason != THOST_FTDC_FCC_NotForceClose ||
            request->LimitPrice != 3100 || request->VolumeTotalOriginal != 1) return -98;
        const int index = close_count_++;
        insert_id_ = id;
        auto& order = close_orders_[index];
        auto& trade = close_trades_[index];
        order = private_order_row(false, true, request->OrderRef, index == 0 ? "     42" : "     43");
        std::strcpy(order.InsertTime, index == 0 ? "09:01:00" : "09:02:00");
        order.Direction = THOST_FTDC_D_Sell;
        order.CombOffsetFlag[0] = offset;
        order.TimeCondition = time;
        order.VolumeCondition = volume;
        trade = private_trade_row();
        std::strcpy(trade.OrderRef, request->OrderRef);
        std::strcpy(trade.OrderSysID, order.OrderSysID);
        std::strcpy(trade.TradeID, index == 0 ? "75" : "76");
        std::strcpy(trade.TradeTime, index == 0 ? "09:01:01" : "09:02:01");
        trade.Direction = THOST_FTDC_D_Sell;
        trade.OffsetFlag = offset;
        if (split_reducing()) std::puts(index == 0
            ? "Fixture Trader reducing CloseToday" : "Fixture Trader reducing CloseYesterday");
        std::puts("Fixture Trader received one order insert");
        std::fflush(stdout);
        // A filled order is not the trade. Deliver both actual SPI facts
        // with an unknown immediate return, no synthetic economic event.
        spi_->OnRtnOrder(&order);
        spi_->OnRtnTrade(&trade);
        return -1;
    }

    // The isolated-order fixture represents a previously persisted intent,
    // with no request being sent by this test. Real SPI callback on the
    // native worker thread, not an injected Core order event.
    static CThostFtdcTradeField private_trade_row() {
        CThostFtdcTradeField row{};
        std::strcpy(row.BrokerID, "0000");
        std::strcpy(row.InvestorID, "investor");
        std::strcpy(row.ExchangeID, "SHFE");
        std::strcpy(row.InstrumentID, "rb2701");
        std::strcpy(row.OrderRef, "27");
        std::strcpy(row.OrderSysID, "   123");
        std::strcpy(row.TradeID, "73");
        std::strcpy(row.TradingDay, "20261201");
        std::strcpy(row.TradeDate, "20261201");
        std::strcpy(row.TradeTime, "09:00:01");
        row.Direction = THOST_FTDC_D_Buy;
        row.OffsetFlag = THOST_FTDC_OF_Open;
        row.HedgeFlag = THOST_FTDC_HF_Speculation;
        row.Price = 3100;
        row.Volume = 1;
        return row;
    }

    void emit_private_trade() {
        auto row = private_trade_row();
        std::puts("Fixture Trader isolated opening trade");
        std::fflush(stdout);
        spi_->OnRtnTrade(&row);
    }

    static CThostFtdcOrderField private_order_row(bool canceled, bool filled,
                            const char* order_ref, const char* system_id) {
        CThostFtdcOrderField row{};
        std::strcpy(row.BrokerID, "0000");
        std::strcpy(row.InvestorID, "investor");
        std::strcpy(row.UserID, "fixture");
        std::strcpy(row.AccountID, "funds");
        std::strcpy(row.CurrencyID, "CNY");
        std::strcpy(row.ExchangeID, "SHFE");
        std::strcpy(row.InstrumentID, "rb2701");
        std::strcpy(row.OrderSysID, system_id);
        std::strcpy(row.OrderRef, order_ref);
        row.FrontID = 7;
        row.SessionID = -42;
        std::strcpy(row.TradingDay, "20261201");
        std::strcpy(row.InsertDate, "20261201");
        std::strcpy(row.InsertTime, "09:00:00");
        if (canceled) std::strcpy(row.CancelTime, "09:01:00");
        row.Direction = THOST_FTDC_D_Buy;
        row.OrderStatus = filled ? THOST_FTDC_OST_AllTraded
            : canceled ? THOST_FTDC_OST_Canceled : THOST_FTDC_OST_NoTradeQueueing;
        row.OrderSubmitStatus = THOST_FTDC_OSS_Accepted;
        row.OrderPriceType = THOST_FTDC_OPT_LimitPrice;
        row.TimeCondition = THOST_FTDC_TC_GFD;
        row.VolumeCondition = THOST_FTDC_VC_AV;
        row.ContingentCondition = THOST_FTDC_CC_Immediately;
        row.ForceCloseReason = THOST_FTDC_FCC_NotForceClose;
        row.CombOffsetFlag[0] = THOST_FTDC_OF_Open;
        row.CombHedgeFlag[0] = THOST_FTDC_HF_Speculation;
        row.LimitPrice = 3100;
        row.VolumeTotalOriginal = 1;
        row.VolumeTraded = filled ? 1 : 0;
        row.VolumeTotal = filled ? 0 : 1;
        return row;
    }

    void emit_query_cancel_notice() {
        const auto recovery = std::getenv("CTP_FIXTURE_RUNTIME_CANCELED_FILL");
        if (!recovery) return;
        auto order = private_order_row(true, false, "27", "   123");
        queried_open_ = private_trade_row();
        const bool after_cancel = std::strcmp(recovery, "queued-after-cancel") == 0;
        const auto when = stamp_current(order, queried_open_) + 8 * 3600 - (after_cancel ? 1 : 0);
        std::tm local{};
        gmtime_r(&when, &local);
        std::strftime(order.CancelTime, sizeof(order.CancelTime), "%H:%M:%S", &local);
        std::strcpy(order.InsertDate, order.TradingDay);
        std::strcpy(order.InsertTime, "00:00:00");
        order.VolumeTotalOriginal = 2;
        order.VolumeTraded = std::strcmp(recovery, "queued-over-cancel-quantity") == 0 ? 0 : 1;
        order.VolumeTotal = 2 - order.VolumeTraded;
        query_cancel_ready_.store(true);
        std::puts("Fixture Trader sent the private cancellation before the fill query");
        std::fflush(stdout);
        spi_->OnRtnOrder(&order);
    }

    void emit_private_order(bool canceled, bool filled = false,
                            const char* order_ref = "27", const char* system_id = "   123") {
        auto row = private_order_row(canceled, filled, order_ref, system_id);
        std::puts(filled ? "Fixture Trader isolated filled order"
            : canceled ? "Fixture Trader isolated canceled order" : "Fixture Trader isolated accepted order");
        std::fflush(stdout);
        spi_->OnRtnOrder(&row);
    }

    static CThostFtdcTradeField trade_row(const OpeningTrade& trade) {
        CThostFtdcTradeField row{};
        std::strcpy(row.BrokerID, "0000");
        std::strcpy(row.InvestorID, "investor");
        std::strcpy(row.ExchangeID, "SHFE");
        std::strcpy(row.InstrumentID, trade.instrument);
        std::strcpy(row.OrderSysID, trade.order_id);
        std::strcpy(row.TradeID, trade.trade_id);
        std::strcpy(row.OrderRef, trade.order_id);
        std::strcpy(row.TradingDay, "20261201");
        std::strcpy(row.TradeDate, "20261130");
        std::strcpy(row.TradeTime, "21:00:48");
        row.Direction = trade.direction;
        row.OffsetFlag = THOST_FTDC_OF_Open;
        row.HedgeFlag = THOST_FTDC_HF_Speculation;
        row.Price = trade.price;
        row.Volume = 1;
        return row;
    }

    static bool with_settled_trade() { return std::getenv("CTP_FIXTURE_SETTLED_TRADE") != nullptr; }
    static bool overnight() { return rollover_recovery() || std::getenv("CTP_FIXTURE_OVERNIGHT") != nullptr; }
    static bool multiple() { return std::getenv("CTP_FIXTURE_MULTIPLE_TRADES") != nullptr; }
    static std::span<const OpeningTrade> trades() {
        if (!with_settled_trade() || overnight()) return {};
        if (multiple()) return multiple_trades;
        return single_trade;
    }

    CThostFtdcTraderSpi* spi_ = nullptr;
    bool authenticated_ = false;
    bool disconnected_ = false;
    RecoveryFault recovery_fault_ = RecoveryFault::None;
    bool runtime_initial_order_seen_ = false;
    bool runtime_initial_trade_seen_ = false;
    bool runtime_initial_position_seen_ = false;
    std::atomic<int> runtime_pending_request_{0};
    std::atomic<int> runtime_completed_request_{0};
    bool runtime_followup_seen_ = false;
    CThostFtdcOrderField receipt_order_{};
    CThostFtdcTradeField receipt_trade_{};
    std::atomic<bool> receipt_ready_{false};
    std::atomic<bool> receipt_filled_{false};
    int receipt_queries_ = 0;
    std::jthread worker_;
};

void report_read_only_factory(const char* api, const char* detail) {
    if (is_read_only_example()) {
        std::printf("Fixture %s factory%s\n", api, detail);
        std::fflush(stdout);
    }
}
}

CThostFtdcTraderApi* CThostFtdcTraderApi::CreateFtdcTraderApi(const char*, bool production_mode) {
    report_read_only_factory("Trader", production_mode ? " production_mode=true" : " production_mode=false");
    return new FixtureTrader;
}

CThostFtdcMdApi* CThostFtdcMdApi::CreateFtdcMdApi(const char*, bool, bool, bool production_mode) {
    report_read_only_factory("MD", production_mode ? " production_mode=true" : " production_mode=false");
    return new FixtureMd;
}

// The fixture exercises the official CTP header ABI, not the broker binary.
const char* CThostFtdcMdApi::GetApiVersion() { return "v6.7.13_fixture"; }
const char* CThostFtdcTraderApi::GetApiVersion() { return "v6.7.13_fixture"; }
