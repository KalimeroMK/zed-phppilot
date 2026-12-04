<?php

namespace app\controllers;

use app\models\User;
use Yii;
use yii\helpers\Url;
use yii\web\Controller;

class SiteController extends Controller
{
    public function actionIndex(User $user)
    {
        $cfg = Yii::getAlias('@app/config/web.php');
        $url = Url::to(['site/contact']);
        $msg = Yii::t('app', 'welcome');
        $missingMsg = Yii::t('app', 'non_existent_key');
        $mailer = Yii::$app->customMailer;
        $email = $user->email;
        $missingView = $this->render('missing_view');
        return $this->render('index');
    }

    public function actionContact()
    {
        return $this->renderPartial('index');
    }
}
