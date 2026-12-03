// Controlled Trader SDK fixture for read-only reconnect and execution history.
#include "ThostFtdcTraderApi.h"

#include <chrono>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <filesystem>
#include <thread>

namespace {
enum class RecoveryFault { None, NewOrder, PrivateTrade };

class FixtureTrader final : public CThostFtdcTraderApi {
public:
    void RegisterSpi(CThostFtdcTraderSpi* spi) override { spi_ = spi; }
    void Init() override {
        const char* marker = std::getenv("CTP_FIXTURE_RECOVERY_FAULT_FILE");
        const char* fault = std::getenv("CTP_FIXTURE_RECOVERY_FAULT");
        if (marker && fault && std::filesystem::exists(marker)) {
            if (std::strcmp(fault, "new-order") == 0) recovery_fault_ = RecoveryFault::NewOrder;
            if (std::strcmp(fault, "private-trade") == 0) recovery_fault_ = RecoveryFault::PrivateTrade;
        }
        worker_ = std::jthread([this](std::stop_token stop) {
            spi_->OnFrontConnected();
            const char* trigger = std::getenv("CTP_FIXTURE_DISCONNECT_FILE");
            while (!stop.stop_requested()) {
                std::error_code error;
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
    int ReqAuthenticate(CThostFtdcReqAuthenticateField*, int id) override {
        authenticated_ = true;
        CThostFtdcRspAuthenticateField response{};
        spi_->OnRspAuthenticate(&response, nullptr, id, true);
        std::puts("Fixture Trader authenticated");
        std::fflush(stdout);
        return 0;
    }
    int ReqUserLogin(CThostFtdcReqUserLoginField*, int id) override {
        if (!authenticated_) return -1;
        CThostFtdcRspUserLoginField response{};
        const char* day = std::getenv("CTP_FIXTURE_LOGIN_DAY");
        std::snprintf(response.TradingDay, sizeof(response.TradingDay), "%s", day ? day : "20261201");
        spi_->OnRspUserLogin(&response, nullptr, id, true);
        return 0;
    }
    int ReqQryInstrument(CThostFtdcQryInstrumentField* request, int id) override {
        CThostFtdcInstrumentField instrument{};
        std::strcpy(instrument.InstrumentID, request->InstrumentID);
        std::strcpy(instrument.ExchangeID, "SHFE");
        std::strcpy(instrument.ProductID, with_settled_trade() ? "hc" : "rb");
        std::strcpy(instrument.OpenDate, "20260102");
        std::strcpy(instrument.ExpireDate, "20270115");
        instrument.ProductClass = THOST_FTDC_PC_Futures;
        instrument.VolumeMultiple = 10;
        instrument.PriceTick = 1.0;
        spi_->OnRspQryInstrument(&instrument, nullptr, id, true);
        return 0;
    }
    int ReqQryTradingAccount(CThostFtdcQryTradingAccountField*, int id) override {
        CThostFtdcTradingAccountField account{};
        std::strcpy(account.CurrencyID, "CNY");
        account.Balance = 1000000.0;
        account.Available = 1000000.0;
        spi_->OnRspQryTradingAccount(&account, nullptr, id, true);
        return 0;
    }
    int ReqQryInvestorPosition(CThostFtdcQryInvestorPositionField*, int id) override {
        if (with_settled_trade()) {
            CThostFtdcInvestorPositionField row{};
            std::strcpy(row.InstrumentID, "hc2701");
            std::strcpy(row.ExchangeID, "SHFE");
            std::strcpy(row.TradingDay, "20261201");
            row.HedgeFlag = THOST_FTDC_HF_Speculation;
            row.PosiDirection = THOST_FTDC_PD_Short;
            row.PositionDate = THOST_FTDC_PSD_Today;
            row.Position = 1;
            row.TodayPosition = 1;
            spi_->OnRspQryInvestorPosition(&row, nullptr, id, false);
        }
        spi_->OnRspQryInvestorPosition(nullptr, nullptr, id, true);
        return 0;
    }
    int ReqQryOrder(CThostFtdcQryOrderField*, int id) override {
        if (with_settled_trade()) {
            CThostFtdcOrderField row{};
            std::strcpy(row.ExchangeID, "SHFE");
            std::strcpy(row.InstrumentID, "hc2701");
            std::strcpy(row.OrderSysID, "42");
            std::strcpy(row.TradingDay, "20261201");
            std::strcpy(row.InsertDate, "20261130");
            std::strcpy(row.InsertTime, "21:00:47");
            row.Direction = THOST_FTDC_D_Sell;
            row.OrderStatus = THOST_FTDC_OST_AllTraded;
            row.OrderSubmitStatus = THOST_FTDC_OSS_InsertSubmitted;
            row.OrderPriceType = THOST_FTDC_OPT_LimitPrice;
            row.TimeCondition = THOST_FTDC_TC_GFD;
            row.VolumeCondition = THOST_FTDC_VC_AV;
            row.ContingentCondition = THOST_FTDC_CC_Immediately;
            row.ForceCloseReason = THOST_FTDC_FCC_NotForceClose;
            row.CombOffsetFlag[0] = THOST_FTDC_OF_Open;
            row.CombHedgeFlag[0] = THOST_FTDC_HF_Speculation;
            row.LimitPrice = 3177.0;
            row.VolumeTotalOriginal = 1;
            row.VolumeTraded = 1;
            spi_->OnRspQryOrder(&row, nullptr, id, false);
            if (recovery_fault_ == RecoveryFault::NewOrder) {
                std::strcpy(row.OrderSysID, "43");
                std::strcpy(row.InsertTime, "21:00:49");
                row.OrderStatus = THOST_FTDC_OST_NoTradeQueueing;
                row.OrderSubmitStatus = THOST_FTDC_OSS_Accepted;
                row.VolumeTraded = 0;
                row.VolumeTotal = 1;
                spi_->OnRspQryOrder(&row, nullptr, id, false);
            }
        }
        spi_->OnRspQryOrder(nullptr, nullptr, id, true);
        return 0;
    }
    int ReqQryTrade(CThostFtdcQryTradeField*, int id) override {
        if (with_settled_trade()) {
            CThostFtdcTradeField row{};
            std::strcpy(row.ExchangeID, "SHFE");
            std::strcpy(row.InstrumentID, "hc2701");
            std::strcpy(row.OrderSysID, "42");
            std::strcpy(row.TradeID, "73");
            std::strcpy(row.TradingDay, "20261201");
            std::strcpy(row.TradeDate, "20261130");
            std::strcpy(row.TradeTime, "21:00:48");
            row.Direction = THOST_FTDC_D_Sell;
            row.OffsetFlag = THOST_FTDC_OF_Open;
            row.HedgeFlag = THOST_FTDC_HF_Speculation;
            row.Price = 3179.0;
            row.Volume = 1;
            spi_->OnRspQryTrade(&row, nullptr, id, false);
            if (recovery_fault_ == RecoveryFault::PrivateTrade) {
                spi_->OnRtnTrade(&row);
            }
        }
        spi_->OnRspQryTrade(nullptr, nullptr, id, true);
        return 0;
    }
#include "ctp-unimplemented.inc"

private:
    static bool with_settled_trade() { return std::getenv("CTP_FIXTURE_SETTLED_TRADE") != nullptr; }

    CThostFtdcTraderSpi* spi_ = nullptr;
    bool authenticated_ = false;
    bool disconnected_ = false;
    RecoveryFault recovery_fault_ = RecoveryFault::None;
    std::jthread worker_;
};
}

CThostFtdcTraderApi* CThostFtdcTraderApi::CreateFtdcTraderApi(const char*, bool) {
    return new FixtureTrader;
}
