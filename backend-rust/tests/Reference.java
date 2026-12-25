import com.demeter.backend.DemeterBackendApplication;
import com.demeter.backend.auth.spi.WechatCodeExchangeClient;
import com.demeter.backend.auth.spi.WechatIdentity;
import com.demeter.backend.auth.infrastructure.WechatLoginRejectedException;
import org.springframework.boot.builder.SpringApplicationBuilder;
import org.springframework.context.annotation.Bean;
import org.springframework.context.annotation.Configuration;
import org.springframework.context.annotation.Primary;

// Only compiled by the HTTP comparison, outside the Java checkout.
@Configuration
public class Reference {
    @Bean
    @Primary
    WechatCodeExchangeClient localExchange() {
        return code -> {
            if (code.equals("rejected")) {
                throw new WechatLoginRejectedException("WeChat rejected the login code (40029)");
            }
            return new WechatIdentity("fake-" + code, null);
        };
    }

    public static void main(String[] args) {
        new SpringApplicationBuilder(DemeterBackendApplication.class, Reference.class)
                .profiles("test")
                .run("--server.address=127.0.0.1", "--server.port=" + Integer.parseInt(args[0]),
                        "--management.server.address=127.0.0.1", "--management.server.port=0",
                        "--spring.config.location=classpath:/",
                        "--spring.datasource.driver-class-name=org.h2.Driver",
                        "--spring.datasource.url=jdbc:h2:mem:reference;MODE=MySQL;DATABASE_TO_LOWER=TRUE;DEFAULT_NULL_ORDERING=HIGH;DB_CLOSE_DELAY=-1",
                        "--demeter.rate-limit.enabled=true");
    }
}
