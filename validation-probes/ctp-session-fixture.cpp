// Controlled Trader SDK fixture for reconnecting a read-only empty account.
#include "ThostFtdcTraderApi.h"

#include <chrono>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <filesystem>
#include <thread>

namespace {
class FixtureTrader final : public CThostFtdcTraderApi {
public:
    void RegisterSpi(CThostFtdcTraderSpi* spi) override { spi_ = spi; }
    void Init() override {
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
        spi_->OnRspUserLogin(&response, nullptr, id, true);
        return 0;
    }
    int ReqQryInstrument(CThostFtdcQryInstrumentField* request, int id) override {
        CThostFtdcInstrumentField instrument{};
        std::strcpy(instrument.InstrumentID, request->InstrumentID);
        std::strcpy(instrument.ExchangeID, "SHFE");
        std::strcpy(instrument.ProductID, "rb");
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
        spi_->OnRspQryInvestorPosition(nullptr, nullptr, id, true);
        return 0;
    }
    int ReqQryOrder(CThostFtdcQryOrderField*, int id) override {
        spi_->OnRspQryOrder(nullptr, nullptr, id, true);
        return 0;
    }
    int ReqQryTrade(CThostFtdcQryTradeField*, int id) override {
        spi_->OnRspQryTrade(nullptr, nullptr, id, true);
        return 0;
    }
#include "ctp-unimplemented.inc"

private:
    CThostFtdcTraderSpi* spi_ = nullptr;
    bool authenticated_ = false;
    bool disconnected_ = false;
    std::jthread worker_;
};
}

CThostFtdcTraderApi* CThostFtdcTraderApi::CreateFtdcTraderApi(const char*, bool) {
    return new FixtureTrader;
}
